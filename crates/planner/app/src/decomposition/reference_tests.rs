//! The decomposition input against oh_my_date b7dbd54:
//! `tests/fixtures/decomposition-reference.json` holds what the reference's
//! `buildDecompositionLlmInput` and `intakeQueryText` gave for 15 inputs (every
//! field, blank texts, prerequisites as text, list, flag, null and empty
//! list, personal data and secrets, fence attacks, two templates, notes that
//! rank and one that does not), with the note context the service builds
//! (none without a picked section). How to regenerate it is in
//! `docs/planner/README.md` ("AI decomposition").

use std::collections::BTreeMap;

use ohmydate_domain::{
    CurrentProgress, EstimatedScope, StepEstimate, TaskPriority, TemplateSource, TemplateStats,
};
use serde_json::Value;

use super::*;

const REFERENCE: &str = include_str!("../../tests/fixtures/decomposition-reference.json");

fn text(value: &Value) -> String {
    value.as_str().unwrap().to_owned()
}

fn input_of(value: &Value) -> IntakeInput {
    let optional = |key: &str| value.get(key).map(text);
    IntakeInput {
        title: text(&value["title"]),
        description: optional("description"),
        deliverable: optional("deliverable"),
        due_at: value
            .get("dueAt")
            .map(|due| Instant::parse_rfc3339(due.as_str().unwrap()).unwrap()),
        due_date: None,
        estimated_scope: value
            .get("estimatedScope")
            .map(|scope| EstimatedScope::parse(scope.as_str().unwrap()).unwrap()),
        current_progress: value.get("currentProgress").map(|progress| match progress {
            Value::String(words) => CurrentProgress::Text(words.clone()),
            other => CurrentProgress::Fraction(other.as_f64().unwrap()),
        }),
        availability_confirmed: value
            .get("availabilityConfirmed")
            .map(|flag| flag.as_bool().unwrap()),
        prerequisites: value
            .get("prerequisites")
            .map(|prerequisites| match prerequisites {
                Value::String(words) => IntakeValue::Text(words.clone()),
                Value::Array(items) => IntakeValue::List(items.iter().map(text).collect()),
                Value::Bool(flag) => IntakeValue::Bool(*flag),
                Value::Null => IntakeValue::Null,
                other => IntakeValue::Number(other.as_f64().unwrap()),
            }),
        priority: value
            .get("priority")
            .map(|priority| TaskPriority::new(priority.as_i64().unwrap()).unwrap()),
        max_focus_minutes: value
            .get("maxFocusMinutes")
            .map(|minutes| u16::try_from(minutes.as_u64().unwrap()).unwrap()),
        review_needed: value
            .get("reviewNeeded")
            .map(|flag| flag.as_bool().unwrap()),
    }
}

fn template_of(value: &Value) -> TaskTemplate {
    let at = Instant::from_epoch_ms(0).unwrap();
    let ratio = |key: &str| value["stats"].get(key).map(|ratio| ratio.as_f64().unwrap());
    TaskTemplate {
        id: Id::parse(value["id"].as_str().unwrap()).unwrap(),
        name: text(&value["name"]),
        steps: value["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|step| DecompositionStep {
                key: text(&step["key"]),
                title: text(&step["title"]),
                deliverable: text(&step["deliverable"]),
                done_criteria: text(&step["doneCriteria"]),
                kind: StepKind::parse(step["kind"].as_str().unwrap()).unwrap(),
                estimate: StepEstimate {
                    p50_minutes: u32::try_from(step["estimate"]["p50Minutes"].as_u64().unwrap())
                        .unwrap(),
                    p90_minutes: u32::try_from(step["estimate"]["p90Minutes"].as_u64().unwrap())
                        .unwrap(),
                },
                depends_on: step["dependsOn"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(text)
                    .collect(),
                splittable: step["splittable"].as_bool().unwrap(),
            })
            .collect(),
        stats: TemplateStats {
            sample_count: value["stats"]
                .get("sampleCount")
                .map(|count| u32::try_from(count.as_u64().unwrap()).unwrap()),
            mean_ratio: ratio("meanRatio"),
            p90_ratio: ratio("p90Ratio"),
            learned: false,
        },
        source: TemplateSource::parse(value["source"].as_str().unwrap()).unwrap(),
        confidence: value["confidence"].as_f64().unwrap(),
        version: Version::INITIAL,
        created_at: at,
        updated_at: at,
    }
}

#[test]
fn the_input_and_the_query_text_are_the_reference_s() {
    let reference: Value = serde_json::from_str(REFERENCE).unwrap();
    let owner = reference["owner"].as_str().unwrap();
    let cases = reference["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 15);
    let mut grounded = 0;
    for case in cases {
        let id = case["id"].as_str().unwrap();
        let input = input_of(&case["input"]);
        let query = intake_query_text(&input);
        assert_eq!(query, case["queryText"].as_str().unwrap(), "{id}: query");

        let template = case.get("template").map(template_of);
        let updated: Vec<i64> = case.get("notes").map_or_else(Vec::new, |notes| {
            notes
                .as_array()
                .unwrap()
                .iter()
                .map(|note| {
                    Instant::parse_rfc3339(note["updatedAt"].as_str().unwrap())
                        .unwrap()
                        .epoch_ms()
                })
                .collect()
        });
        let documents: Vec<NoteDocument<'_>> = case.get("notes").map_or_else(Vec::new, |notes| {
            notes
                .as_array()
                .unwrap()
                .iter()
                .zip(&updated)
                .map(|(note, updated_at)| NoteDocument {
                    id: note["id"].as_str().unwrap(),
                    owner_id: note["ownerId"].as_str().unwrap(),
                    title: note["title"].as_str().unwrap(),
                    body_md: note["bodyMd"].as_str().unwrap(),
                    llm_allowed: note["llmAllowed"].as_bool().unwrap(),
                    version: u32::try_from(note["version"].as_u64().unwrap()).unwrap(),
                    updated_at: *updated_at,
                    deleted_at: None,
                })
                .collect()
        });
        let context = case.get("notes").and_then(|_| {
            let context = build_note_context(&NoteContextRequest {
                owner_id: owner,
                query: &query,
                documents: &documents,
                limits: DEFAULT_NOTE_CONTEXT_LIMITS,
            })
            .unwrap();
            (!context.is_empty()).then_some(context)
        });
        assert_eq!(
            context.is_some(),
            case["grounded"].as_bool().unwrap(),
            "{id}: grounded"
        );
        grounded += usize::from(context.is_some());

        let mut report = RedactionReport::new();
        let built = build_input(
            &input,
            template.as_ref(),
            case["language"].as_str().unwrap(),
            context.as_ref(),
            &mut report,
        )
        .unwrap();
        assert_eq!(built, case["expected"]["input"], "{id}: input");
        let expected: BTreeMap<String, u64> = case["expected"]["redactionReport"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(kind, count)| (kind.clone(), count.as_u64().unwrap()))
            .collect();
        assert_eq!(ai_runs::report_counts(&report), expected, "{id}: report");
    }
    assert_eq!(grounded, 4);
}
