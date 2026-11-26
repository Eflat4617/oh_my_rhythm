//! Deterministic type detection (SERVER-SPEC §7.10 2252–2254; the
//! reference's `services/api/src/application/intake/detection.ts` with the
//! weights of `config.ts`, `intake-agent-config@1`).
//!
//! An intake's title is compared with each template by two Jaccard
//! similarities of word tokens (with the template's name, and with all its
//! text), the template's source and how often the user turned it down. The
//! best template scoring at least 0.5 is proposed as `similar`; the LLM never
//! changes the classification (DECISIONS D32: the fork does not call it).
//! Scores, reasons and the token split match the reference's outputs
//! (`detection-reference.json`, from the TypeScript code).

use std::collections::BTreeSet;
use std::sync::OnceLock;

use ohmydate_domain::{
    Classification, DetectedType, INTAKE_CONFIG_VERSION, Id, IntakeField, TaskTemplate,
    TemplateSource, truncate_utf16, utf16_len,
};
use ohmydate_store::templates;
use regex::Regex;

use crate::{AppError, Unit};

/// Weight of the Jaccard similarity of the title and the template's name.
pub const TAG_JACCARD_WEIGHT: f64 = 0.35;
/// Weight of "same owner" (always 1: a file has one owner).
pub const PROJECT_MATCH_WEIGHT: f64 = 0.25;
/// Weight of the Jaccard similarity of the title and all the template's text.
pub const TEXT_SIMILARITY_WEIGHT: f64 = 0.3;
/// Weight of the template's source (system 1, user 0.5).
pub const META_MATCH_WEIGHT: f64 = 0.1;
/// Most a template loses for having been turned down.
pub const FALSE_POSITIVE_PENALTY: f64 = 0.15;
/// The penalty is full from this many rejections on.
pub const MAX_FALSE_POSITIVE_COUNT: u64 = 3;
/// A score at or above this is a confident proposal.
pub const SIMILAR_THRESHOLD: f64 = 0.75;
/// A score at or above this is proposed (below [`SIMILAR_THRESHOLD`] with
/// the reason `weak_similarity`).
pub const WEAK_THRESHOLD: f64 = 0.5;
/// Detection reads at most this many templates, the first by name, then id.
pub const MAX_DETECTION_TEMPLATES: usize = 100;

const MAX_REASON_LENGTH: usize = 200;
const MAX_NAME_IN_REASON: usize = 120;

/// One template's score against an intake title.
#[derive(Debug, Clone, PartialEq)]
pub struct TemplateScore {
    pub template_id: Id,
    /// 0 to 1.
    pub score: f64,
    pub tag_jaccard: f64,
    pub text_similarity: f64,
    pub reasons: Vec<String>,
}

/// Runs of characters that are neither letters nor numbers
/// (`/[^\p{L}\p{N}]+/u`).
///
/// # Panics
///
/// Only if the constant pattern does not compile, a build defect a test
/// catches.
fn separators() -> &'static Regex {
    static SEPARATORS: OnceLock<Regex> = OnceLock::new();
    SEPARATORS.get_or_init(|| match Regex::new(r"[^\p{L}\p{N}]+") {
        Ok(pattern) => pattern,
        Err(_) => panic!("the token separator pattern does not compile"),
    })
}

/// The tokens of a text (the reference's `tokenizeText`): lowercased, split
/// at every run of characters that are neither letters (`\p{L}`) nor
/// numbers (`\p{N}`), and kept when at least two UTF-16 units long.
#[must_use]
pub fn tokenize(text: &str) -> BTreeSet<String> {
    let lowered = text.to_lowercase();
    separators()
        .split(&lowered)
        .filter(|token| utf16_len(token) >= 2)
        .map(str::to_owned)
        .collect()
}

fn jaccard(left: &BTreeSet<String>, right: &BTreeSet<String>) -> f64 {
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    let intersection = left.intersection(right).count();
    let union = left.len() + right.len() - intersection;
    if union == 0 {
        0.0
    } else {
        intersection as f64 / union as f64
    }
}

fn clamp01(value: f64) -> f64 {
    value.clamp(0.0, 1.0)
}

/// JavaScript's `value.toFixed(3)` for a value from 0 to below 2^53: the
/// nearest number of thousandths to the exact binary value, the larger one on
/// a tie (0.0625 is "0.063", where Rust's formatting gives "0.062").
pub(crate) fn to_fixed_3(value: f64) -> String {
    const LIMIT: f64 = 9_007_199_254_740_992.0; // 2^53
    if !(0.0..LIMIT).contains(&value) {
        return format!("{value:.3}");
    }
    let bits = value.to_bits();
    let biased = (bits >> 52) & 0x7ff;
    let fraction = u128::from(bits & ((1_u64 << 52) - 1));
    let (mantissa, exponent) = if biased == 0 {
        (fraction, -1074_i64)
    } else {
        (
            fraction | (1_u128 << 52),
            i64::try_from(biased).unwrap_or(0) - 1075,
        )
    };
    let scaled = mantissa * 1000;
    let thousandths = if exponent >= 0 {
        // Below 2^53 with a non-negative exponent: a whole number.
        scaled << exponent
    } else {
        let shift = u32::try_from(-exponent).unwrap_or(u32::MAX);
        if shift >= 120 {
            0
        } else {
            let whole = scaled >> shift;
            let rest = scaled & ((1_u128 << shift) - 1);
            whole + u128::from(rest >= 1_u128 << (shift - 1))
        }
    };
    format!("{}.{:03}", thousandths / 1000, thousandths % 1000)
}

/// All of a template's text detection compares a title with: its name and
/// each step's title, deliverable, done criteria and kind.
pub(crate) fn template_text(template: &TaskTemplate) -> String {
    let mut parts: Vec<&str> = vec![&template.name];
    for step in &template.steps {
        parts.extend([
            step.title.as_str(),
            step.deliverable.as_str(),
            step.done_criteria.as_str(),
            step.kind.as_str(),
        ]);
    }
    parts.join(" ")
}

/// Scores one template against an intake title (the reference's
/// `scoreTemplate`): `0.35 × name Jaccard + 0.25 + 0.30 × text Jaccard +
/// 0.10 × source − 0.15 × min(rejections, 3) / 3`, cut to 0..1. The reasons
/// name the configuration, both similarities, the penalty when there is one,
/// the template's name (120 UTF-16 units) and `weak_similarity` for a score
/// from 0.5 to below 0.75.
#[must_use]
pub fn score_template(title: &str, template: &TaskTemplate, false_positives: u64) -> TemplateScore {
    let title_tokens = tokenize(title);
    let tag_jaccard = jaccard(&title_tokens, &tokenize(&template.name));
    let text_similarity = jaccard(&title_tokens, &tokenize(&template_text(template)));
    let meta = match template.source {
        TemplateSource::System => 1.0,
        TemplateSource::User => 0.5,
    };
    let capped = false_positives.min(MAX_FALSE_POSITIVE_COUNT);
    let penalty = FALSE_POSITIVE_PENALTY * (capped as f64 / MAX_FALSE_POSITIVE_COUNT as f64);
    let score = clamp01(
        TAG_JACCARD_WEIGHT * tag_jaccard
            + PROJECT_MATCH_WEIGHT * 1.0
            + TEXT_SIMILARITY_WEIGHT * text_similarity
            + META_MATCH_WEIGHT * meta
            - penalty,
    );
    let mut reasons = vec![
        format!("config:{INTAKE_CONFIG_VERSION}"),
        format!("tag_jaccard={}", to_fixed_3(tag_jaccard)),
        format!("text_similarity={}", to_fixed_3(text_similarity)),
    ];
    if capped > 0 {
        reasons.push(format!("false_positive_penalty={}", to_fixed_3(penalty)));
    }
    reasons.push(format!(
        "template={}",
        truncate_utf16(&template.name, MAX_NAME_IN_REASON)
    ));
    if (WEAK_THRESHOLD..SIMILAR_THRESHOLD).contains(&score) {
        reasons.push("weak_similarity".to_owned());
    }
    TemplateScore {
        template_id: template.id.clone(),
        score,
        tag_jaccard,
        text_similarity,
        reasons,
    }
}

/// Classifies an intake title against `templates` (the reference's
/// `detectTypeDeterministic`): the first best-scoring template is proposed
/// when it scores at least [`WEAK_THRESHOLD`] (`similar`, confidence = its
/// score); otherwise the intake is `new` with confidence `1 − best score`
/// (1 without templates). `false_positives` gives a template's rejection
/// count (0 when it has none).
#[must_use]
pub fn detect_deterministic(
    title: &str,
    templates: &[TaskTemplate],
    missing_required: Vec<IntakeField>,
    false_positives: impl Fn(&Id) -> u64,
) -> DetectedType {
    let mut best: Option<TemplateScore> = None;
    for template in templates {
        let scored = score_template(title, template, false_positives(&template.id));
        if best.as_ref().is_none_or(|best| scored.score > best.score) {
            best = Some(scored);
        }
    }
    let best_score = best.as_ref().map_or(0.0, |best| best.score);
    match best.filter(|best| best.score >= WEAK_THRESHOLD) {
        Some(matched) => DetectedType {
            classification: Classification::Similar,
            template_id: Some(matched.template_id),
            confidence: clamp01(matched.score),
            reasons: matched
                .reasons
                .iter()
                .map(|reason| truncate_utf16(reason, MAX_REASON_LENGTH))
                .collect(),
            missing_required,
        },
        None => DetectedType {
            confidence: 1.0 - best_score,
            ..DetectedType::new_type(missing_required)
        },
    }
}

/// Detects an intake's type against the owner's live templates: the first
/// [`MAX_DETECTION_TEMPLATES`] by name, then id, with their rejection
/// counts.
///
/// # Errors
///
/// Storage failures.
pub fn detect(
    unit: &Unit<'_>,
    title: &str,
    missing_required: Vec<IntakeField>,
) -> Result<DetectedType, AppError> {
    let mut catalog = templates::list_live(unit.connection)?;
    catalog.truncate(MAX_DETECTION_TEMPLATES);
    let counts = templates::false_positive_counts(unit.connection)?;
    Ok(detect_deterministic(
        title,
        &catalog,
        missing_required,
        |id| {
            counts
                .iter()
                .find(|(template_id, _)| template_id == id)
                .map_or(0, |(_, count)| *count)
        },
    ))
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::{DecompositionStep, Instant, StepEstimate, StepKind, Version};
    use serde_json::Value;

    use super::*;
    use crate::testing::TestApp;

    /// What the TypeScript reference computed (README, "Templates and type
    /// detection").
    const REFERENCE: &str = include_str!("../tests/fixtures/detection-reference.json");

    fn step(
        key: &str,
        title: &str,
        deliverable: &str,
        done: &str,
        kind: StepKind,
    ) -> DecompositionStep {
        DecompositionStep {
            key: key.into(),
            title: title.into(),
            deliverable: deliverable.into(),
            done_criteria: done.into(),
            kind,
            estimate: StepEstimate {
                p50_minutes: 30,
                p90_minutes: 60,
            },
            depends_on: Vec::new(),
            splittable: false,
        }
    }

    fn template(
        id: &str,
        name: &str,
        source: TemplateSource,
        steps: Vec<DecompositionStep>,
    ) -> TaskTemplate {
        let at = Instant::from_epoch_ms(1_767_225_600_000).unwrap();
        TaskTemplate {
            id: Id::parse(id).unwrap(),
            name: name.into(),
            steps,
            stats: ohmydate_domain::TemplateStats::default(),
            source,
            confidence: 0.8,
            version: Version::INITIAL,
            created_at: at,
            updated_at: at,
        }
    }

    /// The reference test's template (`intake-detection.test.ts`).
    fn quarterly() -> TaskTemplate {
        template(
            "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55",
            "Quarterly report",
            TemplateSource::System,
            vec![
                step("s1", "Prepare", "Inputs", "Inputs ready", StepKind::Prep),
                step(
                    "s2",
                    "Write quarterly report",
                    "Report",
                    "Draft done",
                    StepKind::Work,
                ),
                step(
                    "s3",
                    "Review",
                    "Reviewed report",
                    "Review complete",
                    StepKind::Review,
                ),
            ],
        )
    }

    fn none(_: &Id) -> u64 {
        0
    }

    #[test]
    fn the_weights_come_from_the_versioned_config() {
        assert_eq!(INTAKE_CONFIG_VERSION, "intake-agent-config@1");
        let sum =
            TAG_JACCARD_WEIGHT + PROJECT_MATCH_WEIGHT + TEXT_SIMILARITY_WEIGHT + META_MATCH_WEIGHT;
        assert!((sum - 1.0).abs() < 1e-9, "{sum}");
        assert!((SIMILAR_THRESHOLD - 0.75).abs() < f64::EPSILON);
        assert!((WEAK_THRESHOLD - 0.5).abs() < f64::EPSILON);
    }

    #[test]
    fn matching_text_proposes_a_similar_template_and_unrelated_text_stays_new() {
        let quarterly = quarterly();
        let similar = detect_deterministic(
            "Quarterly report",
            std::slice::from_ref(&quarterly),
            Vec::new(),
            none,
        );
        assert_eq!(similar.classification, Classification::Similar);
        assert_eq!(similar.template_id, Some(quarterly.id.clone()));
        assert!(score_template("Quarterly report", &quarterly, 0).score > WEAK_THRESHOLD);

        let unrelated = detect_deterministic(
            "Bake sourdough bread",
            std::slice::from_ref(&quarterly),
            Vec::new(),
            none,
        );
        assert_eq!(unrelated.classification, Classification::New);
        assert_eq!(unrelated.template_id, None);
        assert_eq!(
            unrelated.reasons,
            ["no_similar_template", "config:intake-agent-config@1"]
        );

        let empty = detect_deterministic("Anything", &[], vec![IntakeField::DueAt], none);
        assert_eq!(empty, DetectedType::new_type(vec![IntakeField::DueAt]));
    }

    #[test]
    fn the_false_positive_penalty_crosses_from_similar_to_new_after_repeated_rejection() {
        let quarterly = quarterly();
        let base = score_template("Quarterly", &quarterly, 0).score;
        assert!(base >= WEAK_THRESHOLD);
        let penalized = score_template("Quarterly", &quarterly, 3).score;
        assert!((penalized - (base - FALSE_POSITIVE_PENALTY)).abs() < 1e-6);
        assert!(penalized < WEAK_THRESHOLD);
        // The penalty stops growing at three rejections.
        assert!((score_template("Quarterly", &quarterly, 30).score - penalized).abs() < 1e-12);

        let before = detect_deterministic(
            "Quarterly",
            std::slice::from_ref(&quarterly),
            Vec::new(),
            none,
        );
        assert_eq!(before.classification, Classification::Similar);
        let after = detect_deterministic(
            "Quarterly",
            std::slice::from_ref(&quarterly),
            Vec::new(),
            |id| {
                if *id == quarterly.id { 3 } else { 0 }
            },
        );
        assert_eq!(after.classification, Classification::New);
        assert!((after.confidence - (1.0 - penalized)).abs() < f64::EPSILON);
    }

    fn reference_templates(reference: &Value) -> Vec<TaskTemplate> {
        reference["templates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| {
                let steps = entry["steps"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|step_entry| {
                        let text = |key: &str| step_entry[key].as_str().unwrap().to_owned();
                        step(
                            &text("key"),
                            &text("title"),
                            &text("deliverable"),
                            &text("doneCriteria"),
                            StepKind::parse(&text("kind")).unwrap(),
                        )
                    })
                    .collect();
                template(
                    entry["id"].as_str().unwrap(),
                    entry["name"].as_str().unwrap(),
                    TemplateSource::parse(entry["source"].as_str().unwrap()).unwrap(),
                    steps,
                )
            })
            .collect()
    }

    fn strings(value: &Value) -> Vec<String> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item.as_str().unwrap().to_owned())
            .collect()
    }

    fn same_number(actual: f64, expected: &Value, what: &str) {
        let expected = expected.as_f64().unwrap();
        assert_eq!(
            actual.to_bits(),
            expected.to_bits(),
            "{what}: {actual} != {expected}"
        );
    }

    #[test]
    fn tokens_scores_reasons_and_detections_match_the_reference() {
        let reference: Value = serde_json::from_str(REFERENCE).unwrap();
        let templates = reference_templates(&reference);
        let titles = strings(&reference["titles"]);
        for (title, expected) in titles.iter().zip(reference["tokens"].as_array().unwrap()) {
            let tokens: Vec<String> = tokenize(title).into_iter().collect();
            assert_eq!(tokens, strings(expected), "tokens of {title:?}");
        }

        let scores = reference["scores"].as_array().unwrap();
        assert_eq!(scores.len(), titles.len() * templates.len() * 3);
        for entry in scores {
            let title = &titles[usize::try_from(entry[0].as_u64().unwrap()).unwrap()];
            let template = &templates[usize::try_from(entry[1].as_u64().unwrap()).unwrap()];
            let rejections = entry[2].as_u64().unwrap();
            let scored = score_template(title, template, rejections);
            let what = format!("{title:?} × {} × {rejections}", template.name);
            same_number(scored.score, &entry[3], &what);
            same_number(scored.tag_jaccard, &entry[4], &what);
            same_number(scored.text_similarity, &entry[5], &what);
            assert_eq!(scored.reasons, strings(&entry[6]), "{what}");
        }

        let counts: Vec<(Id, u64)> = reference["counts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|pair| {
                (
                    Id::parse(pair[0].as_str().unwrap()).unwrap(),
                    pair[1].as_u64().unwrap(),
                )
            })
            .collect();
        let counted = |id: &Id| {
            counts
                .iter()
                .find(|(template, _)| template == id)
                .map_or(0, |(_, count)| *count)
        };
        let mut reversed = templates.clone();
        reversed.reverse();
        let detections = reference["detections"].as_array().unwrap();
        assert_eq!(detections.len(), titles.len() * 4);
        for entry in detections {
            let title = &titles[usize::try_from(entry[0].as_u64().unwrap()).unwrap()];
            let set = entry[1].as_str().unwrap();
            let detected = match set {
                "all" => detect_deterministic(title, &templates, vec![IntakeField::DueAt], none),
                "counted" => {
                    detect_deterministic(title, &templates, vec![IntakeField::DueAt], counted)
                }
                "none" => detect_deterministic(title, &[], vec![IntakeField::DueAt], none),
                "reversed" => {
                    detect_deterministic(title, &reversed, vec![IntakeField::DueAt], none)
                }
                other => panic!("unknown set {other}"),
            };
            let expected = &entry[2];
            let what = format!("{title:?} in {set}");
            assert_eq!(
                detected.classification.as_str(),
                expected["classification"].as_str().unwrap(),
                "{what}"
            );
            assert_eq!(
                detected.template_id.as_ref().map(Id::as_str),
                expected["templateId"].as_str(),
                "{what}"
            );
            same_number(detected.confidence, &expected["confidence"], &what);
            assert_eq!(detected.reasons, strings(&expected["reasons"]), "{what}");
            assert_eq!(detected.missing_required, [IntakeField::DueAt], "{what}");
        }
    }

    #[test]
    fn thousandths_are_written_as_javascript_writes_them() {
        // `value.toFixed(3)` in Node 24.
        for (value, expected) in [
            (0.0, "0.000"),
            (1.0, "1.000"),
            (0.0625, "0.063"),
            (0.1875, "0.188"),
            (0.3125, "0.313"),
            (0.9375, "0.938"),
            (0.0005, "0.001"),
            (0.0015, "0.002"),
            (0.9995, "1.000"),
            (0.15 * (1.0 / 3.0), "0.050"),
            (0.15 * (2.0 / 3.0), "0.100"),
            (0.15, "0.150"),
            (1.0 / 3.0, "0.333"),
            (2.0 / 3.0, "0.667"),
            (0.5, "0.500"),
            (0.123_456, "0.123"),
            (5e-324, "0.000"),
            (1e-10, "0.000"),
        ] {
            assert_eq!(to_fixed_3(value), expected, "{value}");
        }
    }

    #[test]
    fn detection_reads_the_first_hundred_templates_by_name_and_their_rejections() {
        let test = TestApp::new();
        let run = |work: &dyn Fn(&Unit<'_>) -> Result<(), AppError>| {
            test.app
                .store()
                .write(|transaction| {
                    work(&Unit {
                        connection: transaction,
                        clock: test.clock.as_ref(),
                        ids: test.ids(),
                    })
                })
                .unwrap();
        };
        let detected = |title: &str| {
            test.app
                .read(|unit| detect(unit, title, Vec::new()))
                .unwrap()
        };
        // 100 templates named before "z…", then the one that would match.
        run(&|unit| {
            for index in 0..100_u32 {
                templates::insert(
                    unit.connection,
                    &TaskTemplate {
                        id: unit.ids.next_id(),
                        name: format!("filler {index:03}"),
                        ..quarterly()
                    },
                )?;
            }
            templates::insert(
                unit.connection,
                &TaskTemplate {
                    id: unit.ids.next_id(),
                    name: "zebra census".into(),
                    steps: Vec::new(),
                    ..quarterly()
                },
            )?;
            Ok(())
        });
        assert_eq!(detected("zebra census").classification, Classification::New);

        // Within the first hundred, rejections count.
        let target = test
            .app
            .read(|unit| Ok(templates::list_live(unit.connection)?))
            .unwrap()[0]
            .clone();
        assert_eq!(target.name, "filler 000");
        let first = detected("filler 000");
        assert_eq!(first.template_id, Some(target.id.clone()));
        run(&|unit| {
            let now = unit.clock.now();
            templates::insert_fingerprint(
                unit.connection,
                &templates::Fingerprint {
                    id: unit.ids.next_id(),
                    template_id: target.id.clone(),
                    tags: Vec::new(),
                    keywords: Vec::new(),
                    false_positive_count: 3,
                    version: Version::INITIAL,
                    created_at: now,
                    updated_at: now,
                },
            )?;
            Ok(())
        });
        let penalized = detected("filler 000");
        assert_eq!(penalized.template_id, Some(target.id.clone()));
        assert!(
            penalized
                .reasons
                .contains(&"false_positive_penalty=0.150".to_owned()),
            "{:?}",
            penalized.reasons
        );
        assert!((first.confidence - penalized.confidence - FALSE_POSITIVE_PENALTY).abs() < 1e-9);
        assert!(
            !first
                .reasons
                .iter()
                .any(|reason| reason.starts_with("false_positive"))
        );
    }
}
