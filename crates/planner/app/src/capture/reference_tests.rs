//! The capture against what the TypeScript reference computed
//! (`capture-reference.json`; how to make it: docs/planner/README.md,
//! "Capture"): the calendar, the local now, the output language, the input
//! of a read and the drafts of the recorded and seeded answers.

use ohmydate_domain::{CalendarDate, Instant, LocalTime, resolve_output_language};
use ohmydate_llm::RedactionReport;
use serde_json::Value;

use super::*;

const REFERENCE: &str = include_str!("../../tests/fixtures/capture-reference.json");

fn reference() -> Value {
    serde_json::from_str(REFERENCE).unwrap()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn date(value: &Value) -> CalendarDate {
    CalendarDate::parse(text(value)).unwrap()
}

fn instant_ms(ms: &Value) -> Instant {
    Instant::from_epoch_ms(ms.as_i64().unwrap()).unwrap()
}

fn context_of(value: &Value) -> DraftContext {
    DraftContext::new(text(&value["timeZone"]), instant_ms(&value["nowMs"])).unwrap()
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|item| text(item).to_owned())
        .collect()
}

#[test]
fn the_calendar_is_the_references() {
    let reference = reference();
    for case in reference["calendars"].as_array().unwrap() {
        let days = usize::try_from(case["days"].as_u64().unwrap()).unwrap();
        let ours: Vec<Value> = calendar(date(&case["today"]), days)
            .iter()
            .map(CalendarDay::to_json)
            .collect();
        assert_eq!(Value::Array(ours), case["result"], "{}", case["today"]);
    }
    // Text that is no date never reaches the calendar here: it is no
    // CalendarDate (the reference throws a RangeError).
    for case in reference["calendarErrors"].as_array().unwrap() {
        assert!(case["rangeError"].as_bool().unwrap());
        assert_eq!(CalendarDate::parse(text(&case["today"])), None);
    }
}

#[test]
fn the_local_now_is_the_references() {
    for case in reference()["localNows"].as_array().unwrap() {
        let context = context_of(case);
        let now = local_now(context.zone(), context.now()).unwrap();
        assert_eq!(now.to_json(), case["result"], "{case}");
    }
}

/// Locales whose tag differs on purpose: ICU's aliases and its list of known
/// languages are not ported (`resolve_output_language`).
const LANGUAGE_DIFFERENCES: [(&str, &str); 4] =
    [("iw", "iw"), ("kor", "kor"), ("eng", "eng"), ("qq", "qq")];

#[test]
fn the_output_language_is_the_references_but_for_icu_aliases() {
    for case in reference()["outputLanguages"].as_array().unwrap() {
        let locale = text(&case["locale"]);
        let expected = LANGUAGE_DIFFERENCES
            .iter()
            .find(|(different, _)| *different == locale)
            .map_or_else(|| text(&case["result"]), |(_, ours)| *ours);
        assert_eq!(resolve_output_language(locale), expected, "{locale:?}");
    }
}

#[test]
fn the_input_of_a_read_is_the_references() {
    for case in reference()["inputs"].as_array().unwrap() {
        let kind = match text(&case["kind"]) {
            "task" => CaptureKind::Tasks,
            _ => CaptureKind::Commitments,
        };
        let mut report = RedactionReport::new();
        let input = build_input(
            kind,
            text(&case["text"]),
            &context_of(case),
            text(&case["outputLanguage"]),
            &mut report,
        )
        .unwrap();
        assert_eq!(input, case["input"], "{}", case["text"]);
        assert_eq!(
            report.to_json(),
            case["redactionReport"],
            "{}",
            case["text"]
        );
    }
}

fn task_output(value: &Value) -> TaskParseOutput {
    TaskParseOutput::from_value(value).unwrap()
}

fn commitment_output(value: &Value) -> CommitmentParseOutput {
    CommitmentParseOutput::from_value(value).unwrap()
}

/// The reference's task drafts with the fork's all-day due (D31): a draft
/// the reference made due at 23:59 of a date-only item (`due_time_defaulted`)
/// is due all day on that date here, without the note.
fn expected_tasks(output: &TaskParseOutput, result: &Value, context: &DraftContext) -> TaskCapture {
    let mut drafts = result["drafts"].as_array().unwrap().iter();
    let mut expected = Vec::new();
    for item in output
        .items
        .iter()
        .filter(|item| !trim_js(&item.title).is_empty())
    {
        let draft = drafts.next().unwrap();
        let mut notes = strings(&draft["notes"]);
        let defaulted = notes.iter().any(|note| note == "due_time_defaulted");
        notes.retain(|note| note != "due_time_defaulted");
        let due = match draft.get("dueAt") {
            None => None,
            Some(due_at) if defaulted => {
                let day = CalendarDate::parse(item.due_date.as_deref().unwrap()).unwrap();
                let at = Instant::parse_rfc3339(text(due_at)).unwrap();
                assert_eq!(
                    context
                        .zone()
                        .instant_of(day, LocalTime::parse("23:59").unwrap()),
                    Some(at),
                    "the reference's date-only due is 23:59 that day"
                );
                Some(TaskDue::AllDay(day))
            }
            Some(due_at) => Some(TaskDue::At(Instant::parse_rfc3339(text(due_at)).unwrap())),
        };
        expected.push(TaskDraft {
            title: text(&draft["title"]).to_owned(),
            due,
            notes: notes
                .iter()
                .map(|note| match note.as_str() {
                    "date_assumed" => TaskDraftNote::DateAssumed,
                    "meridiem_assumed" => TaskDraftNote::MeridiemAssumed,
                    "due_dropped" => TaskDraftNote::DueDropped,
                    other => panic!("unknown note {other}"),
                })
                .collect(),
        });
    }
    assert!(drafts.next().is_none());
    TaskCapture {
        drafts: expected,
        leftover: text(&result["leftover"]).to_owned(),
    }
}

fn commitment_json(capture: &CommitmentCapture) -> Value {
    let drafts: Vec<Value> = capture
        .drafts
        .iter()
        .map(|draft| {
            let mut value = serde_json::json!({
                "title": draft.title,
                "timeZone": draft.time_zone,
                "date": draft.date.to_string(),
                "notes": draft.notes.iter().map(|note| note.as_str()).collect::<Vec<_>>(),
            });
            if let Some(rule) = &draft.rrule {
                value["rrule"] = Value::from(rule.as_str());
            }
            if let Some(times) = draft.times {
                value["startAt"] = Value::from(times.start_at.epoch_ms());
                value["endAt"] = Value::from(times.end_at.epoch_ms());
            }
            value
        })
        .collect();
    serde_json::json!({ "drafts": drafts, "leftover": capture.leftover })
}

/// The reference's response with its instants as epoch milliseconds.
fn reference_commitments(result: &Value) -> Value {
    let mut result = result.clone();
    for draft in result["drafts"].as_array_mut().unwrap() {
        for key in ["startAt", "endAt"] {
            if let Some(at) = draft.get(key) {
                let ms = Instant::parse_rfc3339(text(at)).unwrap().epoch_ms();
                draft[key] = Value::from(ms);
            }
        }
    }
    result
}

#[test]
fn the_recorded_answers_convert_as_the_reference_with_all_day_dues() {
    let reference = reference();
    let seoul = DraftContext::new(
        "Asia/Seoul",
        Instant::parse_rfc3339("2026-11-13T05:05:00Z").unwrap(),
    )
    .unwrap();
    let tasks = reference["recorded"]["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 17);
    for case in tasks {
        let output = task_output(&case["output"]);
        assert_eq!(
            task_drafts(&output, &seoul),
            expected_tasks(&output, &case["result"], &seoul),
            "{}",
            case["id"]
        );
        // Every to-do stays a draft.
        assert_eq!(
            task_drafts(&output, &seoul).drafts.len(),
            output.items.len()
        );
    }
    let commitments = reference["recorded"]["commitments"].as_array().unwrap();
    assert_eq!(commitments.len(), 15);
    for case in commitments {
        let output = commitment_output(&case["output"]);
        assert_eq!(
            commitment_json(&commitment_drafts(&output, &seoul)),
            reference_commitments(&case["result"]),
            "{}",
            case["id"]
        );
    }
}

#[test]
fn seeded_answers_in_eleven_zones_convert_as_the_reference() {
    let reference = reference();
    let contexts: Vec<DraftContext> = reference["contexts"]
        .as_array()
        .unwrap()
        .iter()
        .map(context_of)
        .collect();
    let context =
        |case: &Value| &contexts[usize::try_from(case["context"].as_u64().unwrap()).unwrap()];
    let (mut all_day, mut timed, mut dropped) = (0, 0, 0);
    for case in reference["tasks"].as_array().unwrap() {
        let output = task_output(&case["output"]);
        let ours = task_drafts(&output, context(case));
        assert_eq!(
            ours,
            expected_tasks(&output, &case["result"], context(case)),
            "{case}"
        );
        for draft in &ours.drafts {
            match draft.due {
                Some(TaskDue::AllDay(_)) => all_day += 1,
                Some(TaskDue::At(_)) => timed += 1,
                None if draft.notes.contains(&TaskDraftNote::DueDropped) => dropped += 1,
                None => {}
            }
        }
    }
    assert!(
        all_day > 50 && timed > 50 && dropped > 50,
        "{all_day} {timed} {dropped}"
    );
    let (mut offered, mut with_times, mut weekly) = (0, 0, 0);
    for case in reference["commitments"].as_array().unwrap() {
        let ours = commitment_drafts(&commitment_output(&case["output"]), context(case));
        assert_eq!(
            commitment_json(&ours),
            reference_commitments(&case["result"]),
            "{case}"
        );
        offered += ours.drafts.len();
        with_times += ours
            .drafts
            .iter()
            .filter(|draft| draft.times.is_some())
            .count();
        weekly += ours
            .drafts
            .iter()
            .filter(|draft| draft.rrule.is_some())
            .count();
    }
    assert!(
        offered > 80 && with_times > 50 && weekly > 15,
        "{offered} {with_times} {weekly}"
    );
}
