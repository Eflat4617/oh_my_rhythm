//! The template catalog (`listTaskTemplates`, `getTaskTemplate`;
//! SERVER-SPEC §3.6, §7.10; the reference's `pg-task-template-repository.ts`)
//! and the fork's ways to make and keep one (DECISIONS D30).
//!
//! Nothing in the reference creates a template. The fork saves the approved
//! plan of a goal as a user template ([`save_from_goal`]), with a
//! fingerprint whose tokens are detection's, and lets the user rename
//! ([`rename`]) and delete ([`delete`]) one. Differences from the
//! reference's reading, all deliberate: the query matches as literal text,
//! case folded by Unicode (the reference's `ILIKE` reads `%` and `_` as
//! wildcards); names sort in code-point order (the reference's follows the
//! database collation); a malformed cursor is 422 `/cursor` (the reference
//! starts over).

use std::collections::BTreeMap;

use ohmydate_domain::{
    DecompositionDraft, DecompositionStep, DomainError, DraftPatch, Id, MAX_DECOMPOSITION_STEPS,
    MAX_STEP_TITLE_LENGTH, MAX_TEMPLATE_NAME_LENGTH, MAX_TEMPLATE_QUERY_LENGTH,
    MIN_DECOMPOSITION_STEPS, ManualDraftText, SAVED_TEMPLATE_CONFIDENCE, StepEstimate, StepKind,
    Task, TaskTemplate, TemplateSource, TemplateStats, Version, check_draft_shape, code_point_len,
    trim_js, truncate_utf16, validate_decomposition, validate_template_name,
};
use ohmydate_store::{agents, estimates, goals, task_steps, tasks, templates};

use crate::{AppError, Page, Unit, cursor, detection};

/// Templates per page when the request names no limit.
pub const DEFAULT_TEMPLATE_PAGE_LIMIT: u32 = 20;
/// Most templates per page; a larger limit is cut to it.
pub const MAX_TEMPLATE_PAGE_LIMIT: u32 = 100;

/// A template listing (`listTaskTemplates`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TemplateListQuery {
    /// Text the name must contain (trimmed; empty matches every template).
    pub query: Option<String>,
    /// An offset cursor from the previous page.
    pub cursor: Option<String>,
    /// 1 to 100; outside that it is cut to the nearest (default 20).
    pub limit: Option<u32>,
}

/// Live templates whose name contains the query, by name, then id.
///
/// # Errors
///
/// 422 `/query` for a query over 200 characters, 422 `/cursor` for a
/// malformed cursor; storage failures.
pub fn list(unit: &Unit<'_>, query: &TemplateListQuery) -> Result<Page<TaskTemplate>, AppError> {
    let needle = match &query.query {
        Some(text) if code_point_len(text) > MAX_TEMPLATE_QUERY_LENGTH => {
            return Err(DomainError::invalid(
                "/query",
                &format!("query must be at most {MAX_TEMPLATE_QUERY_LENGTH} characters"),
            )
            .into());
        }
        Some(text) => trim_js(text).to_lowercase(),
        None => String::new(),
    };
    let offset = query
        .cursor
        .as_deref()
        .map(cursor::decode_plain_offset)
        .transpose()?
        .unwrap_or(0);
    let limit = query.limit.map_or(DEFAULT_TEMPLATE_PAGE_LIMIT, |limit| {
        limit.clamp(1, MAX_TEMPLATE_PAGE_LIMIT)
    });
    let start = usize::try_from(offset).unwrap_or(usize::MAX);
    let size = usize::try_from(limit).unwrap_or(usize::MAX);
    let mut matching = templates::list_live(unit.connection)?
        .into_iter()
        .filter(|template| needle.is_empty() || template.name.to_lowercase().contains(&needle))
        .skip(start);
    let items: Vec<TaskTemplate> = matching.by_ref().take(size).collect();
    let has_more = matching.next().is_some();
    Ok(Page {
        items,
        next_cursor: has_more.then(|| cursor::encode_plain_offset(offset.saturating_add(limit))),
    })
}

/// A live template (`getTaskTemplate`).
///
/// # Errors
///
/// 404 `task template` when there is none or it was deleted.
pub fn get(unit: &Unit<'_>, id: &Id) -> Result<TaskTemplate, AppError> {
    templates::get(unit.connection, id)?
        .ok_or_else(|| DomainError::not_found("task template", id).into())
}

/// Saving the approved plan of a goal as a template (the fork's, DECISIONS
/// D30).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateSave {
    pub goal_id: Id,
    /// The template's name; the goal's title when `None`.
    pub name: Option<String>,
}

/// The step estimate of a task with none at all, the manual draft's fixed
/// step (30/60). An approval writes every task of a goal an estimate, so
/// only a damaged file gets here.
const NO_ESTIMATE: StepEstimate = StepEstimate {
    p50_minutes: 30,
    p90_minutes: 60,
};

/// The step keys of `tasks`, `s1`, `s2`, … in their order.
fn step_keys(tasks: &[Task]) -> BTreeMap<&Id, String> {
    tasks
        .iter()
        .enumerate()
        .map(|(index, task)| (&task.id, format!("s{}", index + 1)))
        .collect()
}

/// The steps the goal's live tasks make, in the goal's order (the order of
/// its approvals' steps): each task's title (cut to 120 UTF-16 units), its
/// step kind (`work` without one), the tasks of the goal it waits for, its
/// splitting and its latest base estimate (else its current one). The
/// deliverable and done criteria are the approved draft's for that step; a
/// task without one keeps its title as the deliverable and the manual
/// draft's done criteria.
fn outline(unit: &Unit<'_>, goal_id: &Id) -> Result<Vec<DecompositionStep>, AppError> {
    let ids = goals::task_ids(unit.connection, std::slice::from_ref(goal_id))?
        .pop()
        .map(|(_, ids)| ids)
        .unwrap_or_default();
    let mut live = Vec::with_capacity(ids.len());
    for id in &ids {
        if let Some(task) = tasks::get(unit.connection, id)?
            && task.deleted_at.is_none()
        {
            live.push(task);
        }
    }
    if live.is_empty() {
        return Err(DomainError::invalid("/goalId", "the goal has no tasks to save").into());
    }
    if live.len() > MAX_DECOMPOSITION_STEPS {
        return Err(DomainError::invalid(
            "/steps",
            &format!(
                "expected {MIN_DECOMPOSITION_STEPS}-{MAX_DECOMPOSITION_STEPS} steps, got {}",
                live.len()
            ),
        )
        .into());
    }
    let fallback_done = ManualDraftText::of(crate::intake::language(unit)?).work_done_criteria;
    let keys = step_keys(&live);
    let mut drafts: BTreeMap<Id, Option<DecompositionDraft>> = BTreeMap::new();
    let mut steps = Vec::with_capacity(live.len());
    for task in &live {
        let context = task_steps::get(unit.connection, &task.id)?;
        let drafted = match &context {
            Some(context) => {
                if !drafts.contains_key(&context.session_id) {
                    let draft = agents::latest_draft(unit.connection, &context.session_id)?
                        .map(|proposal| proposal.draft);
                    drafts.insert(context.session_id.clone(), draft);
                }
                drafts
                    .get(&context.session_id)
                    .and_then(Option::as_ref)
                    .and_then(|draft| draft.steps.iter().find(|step| step.key == context.step_key))
            }
            None => None,
        };
        let title = truncate_utf16(trim_js(&task.title), MAX_STEP_TITLE_LENGTH);
        let estimate = match estimates::base(unit.connection, &task.id)? {
            Some(base) => Some(base),
            None => estimates::current(unit.connection, &task.id)?,
        }
        .map_or(NO_ESTIMATE, |estimate| StepEstimate {
            p50_minutes: estimate.p50_minutes,
            p90_minutes: estimate.p90_minutes,
        });
        steps.push(DecompositionStep {
            key: keys.get(&task.id).cloned().unwrap_or_default(),
            deliverable: drafted.map_or_else(|| title.clone(), |step| step.deliverable.clone()),
            done_criteria: drafted.map_or_else(
                || fallback_done.to_owned(),
                |step| step.done_criteria.clone(),
            ),
            title,
            kind: context.map_or(StepKind::Work, |context| context.kind),
            estimate,
            depends_on: task
                .depends_on
                .iter()
                .filter_map(|id| keys.get(id).cloned())
                .collect(),
            splittable: task.splittable,
        });
    }
    Ok(steps)
}

/// Checks an outline with the rules a draft is approved by: the shape of the
/// contract's steps, then the blocking rules of [`validate_decomposition`]
/// (3 to 12 steps, a P50 of at most 240 minutes, P90 not below P50, a review
/// or buffer step, no cycle). A template that breaks them would draft
/// something its user could not approve as it is.
fn check_outline(steps: &[DecompositionStep]) -> Result<(), AppError> {
    check_draft_shape(&DraftPatch {
        steps: Some(steps.to_vec()),
        ..DraftPatch::default()
    })?;
    let blocking = validate_decomposition(&DecompositionDraft {
        steps: steps.to_vec(),
        ..DecompositionDraft::default()
    })
    .blocking_issues();
    if blocking.is_empty() {
        Ok(())
    } else {
        Err(DomainError::ValidationFailed(blocking).into())
    }
}

/// The fingerprint tokens of a template, as detection reads it: `tags` the
/// name's, `keywords` those of all its text (`detection::tokenize`).
fn fingerprint_tokens(template: &TaskTemplate) -> (Vec<String>, Vec<String>) {
    (
        detection::tokenize(&template.name).into_iter().collect(),
        detection::tokenize(&detection::template_text(template))
            .into_iter()
            .collect(),
    )
}

/// Saves the approved plan of a goal as a user template (the fork's,
/// DECISIONS D30): the outline of the goal's live tasks (see `outline`:
/// title, kind, order, dependencies, splitting and base estimate per step),
/// named `name` (the goal's title when none), with confidence 0.6, no
/// statistics, and one fingerprint of detection's tokens, so the next
/// intake whose title is like it is `similar` and a rejection counts.
///
/// # Errors
///
/// 422 `/name` for a blank, NUL-holding or long name, then 404 `goal` for
/// an unknown or deleted goal, then 422 `/goalId` for a goal without live
/// tasks, and 422 on `/steps`, a step key or `/steps/<i>/…` when the outline
/// breaks a rule a draft is approved by (`check_outline`). Nothing is
/// written then.
pub fn save_from_goal(unit: &Unit<'_>, save: &TemplateSave) -> Result<TaskTemplate, AppError> {
    let named = save
        .name
        .as_deref()
        .map(validate_template_name)
        .transpose()?;
    let goal = goals::get(unit.connection, &save.goal_id)?
        .filter(|goal| goal.deleted_at.is_none())
        .ok_or_else(|| DomainError::not_found("goal", &save.goal_id))?;
    let name = match named {
        Some(name) => name,
        None => validate_template_name(&truncate_utf16(
            trim_js(&goal.title),
            MAX_TEMPLATE_NAME_LENGTH,
        ))?,
    };
    let steps = outline(unit, &goal.id)?;
    check_outline(&steps)?;
    let now = unit.clock.now();
    let template = TaskTemplate {
        id: unit.ids.next_id(),
        name,
        steps,
        stats: TemplateStats::default(),
        source: TemplateSource::User,
        confidence: SAVED_TEMPLATE_CONFIDENCE,
        version: Version::INITIAL,
        created_at: now,
        updated_at: now,
    };
    templates::insert(unit.connection, &template)?;
    let (tags, keywords) = fingerprint_tokens(&template);
    templates::insert_fingerprint(
        unit.connection,
        &templates::Fingerprint {
            id: unit.ids.next_id(),
            template_id: template.id.clone(),
            tags,
            keywords,
            false_positive_count: 0,
            version: Version::INITIAL,
            created_at: now,
            updated_at: now,
        },
    )?;
    Ok(template)
}

fn require_version(template: &TaskTemplate, expected: Version) -> Result<(), AppError> {
    if template.version == expected {
        Ok(())
    } else {
        Err(DomainError::VersionConflict {
            expected,
            actual: Some(template.version),
        }
        .into())
    }
}

/// Renames a live template (the fork's, DECISIONS D30) at its next version
/// and rewrites its fingerprints' tokens; their rejection counts stay. The
/// same name again writes nothing.
///
/// # Errors
///
/// 422 `/name` (as [`save_from_goal`]), then 404 `task template` for an
/// unknown or deleted template, then 412 `version_conflict`.
pub fn rename(
    unit: &Unit<'_>,
    id: &Id,
    name: &str,
    expected: Version,
) -> Result<TaskTemplate, AppError> {
    let name = validate_template_name(name)?;
    let template = get(unit, id)?;
    require_version(&template, expected)?;
    if template.name == name {
        return Ok(template);
    }
    let now = unit.clock.now();
    templates::rename(unit.connection, id, &name, now)?;
    let renamed = TaskTemplate {
        name,
        version: template.version.next(),
        updated_at: now,
        ..template
    };
    let (tags, keywords) = fingerprint_tokens(&renamed);
    templates::set_fingerprint_tokens(unit.connection, id, &tags, &keywords, now)?;
    Ok(renamed)
}

/// Deletes a live template (the fork's, DECISIONS D30; soft, D12) with its
/// fingerprints. Detection and the catalog no longer see it, nor can a
/// session confirm it; the tasks planned from it, their step context and
/// their samples stay, and learning keeps grouping them by it.
///
/// # Errors
///
/// 404 `task template` for an unknown or deleted template, then 412
/// `version_conflict`.
pub fn delete(unit: &Unit<'_>, id: &Id, expected: Version) -> Result<(), AppError> {
    let template = get(unit, id)?;
    require_version(&template, expected)?;
    templates::soft_delete(unit.connection, id, unit.clock.now())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::ProblemCode;

    use super::*;
    use crate::testing::TestApp;

    fn step(key: &str, title: &str) -> DecompositionStep {
        DecompositionStep {
            key: key.into(),
            title: title.into(),
            deliverable: "결과".into(),
            done_criteria: "끝".into(),
            kind: StepKind::Work,
            estimate: StepEstimate {
                p50_minutes: 30,
                p90_minutes: 60,
            },
            depends_on: Vec::new(),
            splittable: false,
        }
    }

    fn seed(test: &TestApp, name: &str) -> Id {
        test.app
            .store()
            .write(|transaction| -> Result<Id, AppError> {
                let unit = Unit {
                    connection: transaction,
                    clock: test.clock.as_ref(),
                    ids: test.ids(),
                };
                let now = unit.clock.now();
                let template = TaskTemplate {
                    id: unit.ids.next_id(),
                    name: name.into(),
                    steps: vec![step("s1", "준비"), step("s2", "작성"), step("s3", "검토")],
                    stats: TemplateStats::default(),
                    source: TemplateSource::User,
                    confidence: 0.5,
                    version: Version::INITIAL,
                    created_at: now,
                    updated_at: now,
                };
                templates::insert(unit.connection, &template)?;
                Ok(template.id)
            })
            .unwrap()
    }

    fn listed(test: &TestApp, query: &TemplateListQuery) -> Result<Page<TaskTemplate>, AppError> {
        test.app.read(|unit| list(unit, query))
    }

    fn names(page: &Page<TaskTemplate>) -> Vec<&str> {
        page.items
            .iter()
            .map(|template| template.name.as_str())
            .collect()
    }

    fn query(text: &str) -> TemplateListQuery {
        TemplateListQuery {
            query: Some(text.into()),
            ..TemplateListQuery::default()
        }
    }

    fn invalid_at(error: &AppError) -> &str {
        match error {
            AppError::Domain(DomainError::ValidationFailed(issues)) => &issues[0].path,
            other => panic!("expected validation_failed, got {other:?}"),
        }
    }

    #[test]
    fn templates_are_searchable_and_readable() {
        // `templates are owner-scoped and searchable` (intake.test.ts); a file
        // has one owner.
        let test = TestApp::new();
        let id = seed(&test, "Quarterly report");
        seed(&test, "Conference talk");
        let found = listed(&test, &query("quarterly")).unwrap();
        assert_eq!(
            found
                .items
                .iter()
                .map(|template| template.id.clone())
                .collect::<Vec<_>>(),
            std::slice::from_ref(&id)
        );
        assert_eq!(found.next_cursor, None);
        let template = test.app.read(|unit| get(unit, &id)).unwrap();
        assert_eq!(template.steps.len(), 3);
        let unknown = test.ids().next_id();
        let error = test.app.read(|unit| get(unit, &unknown)).unwrap_err();
        assert!(
            matches!(
                &error,
                AppError::Domain(DomainError::NotFound {
                    resource: "task template",
                    ..
                })
            ),
            "{error:?}"
        );
        if let AppError::Domain(domain) = &error {
            assert_eq!(domain.code(), ProblemCode::NotFound);
        }
    }

    #[test]
    fn the_catalog_pages_by_name_with_an_offset_cursor() {
        let test = TestApp::new();
        for index in (0..25).rev() {
            seed(&test, &format!("틀 {index:02}"));
        }
        let first = listed(&test, &TemplateListQuery::default()).unwrap();
        assert_eq!(first.items.len(), 20);
        assert_eq!(first.items[0].name, "틀 00");
        let cursor = first.next_cursor.clone().unwrap();
        assert_eq!(cursor, cursor::encode_plain_offset(20));
        let second = listed(
            &test,
            &TemplateListQuery {
                cursor: Some(cursor),
                ..TemplateListQuery::default()
            },
        )
        .unwrap();
        assert_eq!(
            names(&second),
            ["틀 20", "틀 21", "틀 22", "틀 23", "틀 24"]
        );
        assert_eq!(second.next_cursor, None);
        // Limits are cut to 1..=100.
        let small = listed(
            &test,
            &TemplateListQuery {
                limit: Some(0),
                ..TemplateListQuery::default()
            },
        )
        .unwrap();
        assert_eq!(names(&small), ["틀 00"]);
        let large = listed(
            &test,
            &TemplateListQuery {
                limit: Some(500),
                ..TemplateListQuery::default()
            },
        )
        .unwrap();
        assert_eq!((large.items.len(), large.next_cursor), (25, None));
        // A cursor past the end is an empty page.
        let past = listed(
            &test,
            &TemplateListQuery {
                cursor: Some(cursor::encode_plain_offset(40)),
                ..TemplateListQuery::default()
            },
        )
        .unwrap();
        assert!(past.items.is_empty());

        let bad_cursor = listed(
            &test,
            &TemplateListQuery {
                cursor: Some("not a cursor".into()),
                ..TemplateListQuery::default()
            },
        )
        .unwrap_err();
        assert_eq!(invalid_at(&bad_cursor), "/cursor");
        let long = listed(&test, &query(&"가".repeat(201))).unwrap_err();
        assert_eq!(invalid_at(&long), "/query");
        assert!(
            listed(&test, &query(&"가".repeat(200)))
                .unwrap()
                .items
                .is_empty()
        );
    }

    #[test]
    fn a_query_is_literal_text_folded_by_unicode_case() {
        let test = TestApp::new();
        for name in [
            "ΟΔΟΣ plan",
            "100% done",
            "a_b",
            "abb",
            "İstanbul trip",
            "기말 보고서",
        ] {
            seed(&test, name);
        }
        let deleted = seed(&test, "보고서 지운 것");
        test.app
            .store()
            .write(|transaction| -> Result<usize, AppError> {
                Ok(transaction
                    .execute(
                        "UPDATE task_template SET deleted_at = 1 WHERE id = ?1",
                        [deleted.as_str()],
                    )
                    .map_err(ohmydate_store::StoreError::from)?)
            })
            .unwrap();
        let found = |text: &str| -> Vec<String> {
            names(&listed(&test, &query(text)).unwrap())
                .into_iter()
                .map(str::to_owned)
                .collect()
        };
        assert_eq!(found("οδος"), ["ΟΔΟΣ plan"]);
        assert_eq!(found("%"), ["100% done"]);
        assert_eq!(found("_"), ["a_b"]);
        assert_eq!(found("  PLAN\u{3000}"), ["ΟΔΟΣ plan"]);
        assert_eq!(found("보고서"), ["기말 보고서"]);
        assert_eq!(found("i̇stanbul"), ["İstanbul trip"]);
        assert_eq!(
            found(" ").len(),
            6,
            "a blank query matches every live template"
        );
        assert_eq!(
            listed(&test, &TemplateListQuery::default())
                .unwrap()
                .items
                .len(),
            6
        );
    }
}

#[cfg(test)]
mod save_tests {
    //! Saving an approved plan as a template, and what the next plan makes of
    //! it (DECISIONS D30).

    use ohmydate_domain::{
        AnswerAction, Classification, CurrentProgress, EstimateMethod, EstimatedScope, Instant,
        IntakeAnswer, IntakeField, IntakeInput, IntakeState, IntakeValue, ProblemCode, TaskPatch,
        TypeConfirmation,
    };

    use super::*;
    use crate::estimation::{self, EstimationReset, ResetScope, TaskEstimateInput};
    use crate::intake::{self, IntakeApproval, IntakeSessionCreate, IntakeSessionView};
    use crate::testing::TestApp;

    fn run<T>(
        test: &TestApp,
        work: impl FnOnce(&Unit<'_>) -> Result<T, AppError>,
    ) -> Result<T, AppError> {
        test.clock.advance_ms(1);
        test.app.store().write(|transaction| {
            work(&Unit {
                connection: transaction,
                clock: test.clock.as_ref(),
                ids: test.ids(),
            })
        })
    }

    fn domain(error: &AppError) -> &DomainError {
        match error {
            AppError::Domain(error) => error,
            other => panic!("expected a domain error, got {other:?}"),
        }
    }

    fn paths(error: &AppError) -> Vec<String> {
        match domain(error) {
            DomainError::ValidationFailed(issues) => {
                issues.iter().map(|issue| issue.path.clone()).collect()
            }
            other => panic!("expected validation_failed, got {other:?}"),
        }
    }

    /// An input that answers every required field.
    fn ready(title: &str) -> IntakeInput {
        IntakeInput {
            deliverable: Some("제출할 보고서".into()),
            due_at: Instant::parse_rfc3339("2026-11-20T14:59:00Z").ok(),
            estimated_scope: Some(EstimatedScope::Medium),
            current_progress: Some(CurrentProgress::Fraction(0.3)),
            availability_confirmed: Some(true),
            ..IntakeInput::titled(title)
        }
    }

    fn start(test: &TestApp, title: &str) -> IntakeSessionView {
        run(test, |unit| {
            intake::create_session(
                unit,
                &IntakeSessionCreate {
                    input: ready(title),
                    ..IntakeSessionCreate::default()
                },
            )
        })
        .unwrap()
    }

    fn step(
        key: &str,
        title: &str,
        kind: StepKind,
        (p50_minutes, p90_minutes): (u32, u32),
        depends_on: &[&str],
    ) -> DecompositionStep {
        DecompositionStep {
            key: key.into(),
            title: title.into(),
            deliverable: format!("{title} 결과"),
            done_criteria: format!("{title} 끝"),
            kind,
            estimate: StepEstimate {
                p50_minutes,
                p90_minutes,
            },
            depends_on: depends_on.iter().map(|&key| key.to_owned()).collect(),
            splittable: key == "s2",
        }
    }

    /// The plan the user wrote: four steps, two of them after the first.
    fn report_steps() -> Vec<DecompositionStep> {
        vec![
            step("s1", "자료 조사", StepKind::Prep, (30, 60), &[]),
            step("s2", "초안 쓰기", StepKind::Work, (120, 200), &["s1"]),
            step("s3", "그림 그리기", StepKind::Work, (45, 90), &["s1"]),
            step(
                "s4",
                "다듬고 검토",
                StepKind::Review,
                (30, 45),
                &["s2", "s3"],
            ),
        ]
    }

    /// A new (no template) manual intake titled `title`, its draft rewritten
    /// to `steps` and approved.
    fn planned(test: &TestApp, title: &str, steps: Vec<DecompositionStep>) -> IntakeApproval {
        let started = start(test, title);
        assert_eq!(started.session.state, IntakeState::Clarification);
        // Every required field is known: one answer moves to the draft.
        let drafted = run(test, |unit| {
            intake::answer_questions(
                unit,
                &started.session.id,
                &[IntakeAnswer {
                    field: IntakeField::Deliverable,
                    action: AnswerAction::Answer,
                    value: Some(IntakeValue::Text("제출할 보고서".into())),
                }],
                started.session.version,
            )
        })
        .unwrap();
        assert_eq!(drafted.session.state, IntakeState::Decomposition);
        let edited = run(test, |unit| {
            intake::update_draft(
                unit,
                &drafted.session.id,
                &DraftPatch {
                    steps: Some(steps),
                    ..DraftPatch::default()
                },
                drafted.session.version,
            )
        })
        .unwrap();
        run(test, |unit| {
            intake::approve_draft(unit, &drafted.session.id, edited.version)
        })
        .unwrap()
    }

    fn save(test: &TestApp, goal_id: &Id, name: Option<&str>) -> Result<TaskTemplate, AppError> {
        run(test, |unit| {
            save_from_goal(
                unit,
                &TemplateSave {
                    goal_id: goal_id.clone(),
                    name: name.map(str::to_owned),
                },
            )
        })
    }

    /// Answers "모름" to every question until the interview ends.
    fn not_known(test: &TestApp, mut view: IntakeSessionView) -> IntakeSessionView {
        while view.session.state == IntakeState::Clarification {
            let answers: Vec<IntakeAnswer> = view
                .questions
                .iter()
                .map(|question| IntakeAnswer {
                    field: question.field,
                    action: AnswerAction::Idk,
                    value: None,
                })
                .collect();
            view = run(test, |unit| {
                intake::answer_questions(unit, &view.session.id, &answers, view.session.version)
            })
            .unwrap();
        }
        view
    }

    fn in_step_order(approval: &IntakeApproval) -> Vec<Task> {
        let mut tasks = approval.tasks.clone();
        tasks.sort_by_key(|task| task.goal.as_ref().map_or(0, |goal| goal.position));
        tasks
    }

    fn fingerprints(test: &TestApp, template_id: &Id) -> Vec<templates::Fingerprint> {
        test.app
            .store()
            .read(|connection| templates::fingerprints_of(connection, template_id))
            .unwrap()
    }

    fn rejections(test: &TestApp, template_id: &Id) -> u64 {
        test.app
            .store()
            .read(templates::false_positive_counts)
            .unwrap()
            .into_iter()
            .find(|(id, _)| id == template_id)
            .map_or(0, |(_, count)| count)
    }

    fn count(test: &TestApp, table: &str) -> i64 {
        test.app
            .store()
            .read(|connection| {
                Ok::<_, ohmydate_store::StoreError>(connection.query_row(
                    &format!("SELECT count(*) FROM {table}"),
                    [],
                    |row| row.get(0),
                )?)
            })
            .unwrap()
    }

    fn current(test: &TestApp, task: &Task) -> ohmydate_domain::Estimate {
        test.app
            .read(|unit| estimation::current(unit, &task.id))
            .unwrap()
            .unwrap()
    }

    /// A plan approved, adjusted, saved; the next intake with its title is
    /// `similar`, confirming drafts the template's steps and times, and the
    /// approval writes them with the template as learning's context.
    #[test]
    fn a_saved_plan_is_detected_confirmed_and_drafted_again() {
        let test = TestApp::new();
        let first = planned(&test, "기말 보고서", report_steps());
        let goal_id = first.session.session.goal_id.clone();
        let tasks = in_step_order(&first);
        assert_eq!(tasks.len(), 4);
        // After the approval the user renames a task and re-estimates one.
        run(&test, |unit| {
            crate::tasks::update(
                unit,
                &tasks[2].id,
                &TaskPatch {
                    title: Some("  도표 만들기 ".into()),
                    ..TaskPatch::default()
                },
                tasks[2].version,
            )
        })
        .unwrap();
        run(&test, |unit| {
            estimation::set_task_estimate(
                unit,
                &tasks[1].id,
                &TaskEstimateInput {
                    p50_minutes: 150,
                    p90_minutes: Some(240),
                },
                tasks[1].version,
            )
        })
        .unwrap();

        let template = save(&test, &goal_id, None).unwrap();
        assert_eq!(template.name, "기말 보고서", "the goal's title by default");
        assert_eq!(template.source, TemplateSource::User);
        assert!((template.confidence - SAVED_TEMPLATE_CONFIDENCE).abs() < f64::EPSILON);
        assert_eq!(template.stats, TemplateStats::default());
        assert_eq!(template.version, Version::INITIAL);
        let mut expected = report_steps();
        expected[2].title = "도표 만들기".into();
        expected[1].estimate = StepEstimate {
            p50_minutes: 150,
            p90_minutes: 240,
        };
        assert_eq!(template.steps, expected);
        assert_eq!(
            test.app.read(|unit| get(unit, &template.id)).unwrap(),
            template
        );

        // One fingerprint, in detection's tokens.
        let prints = fingerprints(&test, &template.id);
        assert_eq!(prints.len(), 1);
        assert_eq!(prints[0].tags, ["기말", "보고서"]);
        let keywords: Vec<String> = detection::tokenize(&detection::template_text(&template))
            .into_iter()
            .collect();
        assert_eq!(prints[0].keywords, keywords);
        assert!(prints[0].keywords.contains(&"도표".to_owned()));
        assert_eq!(prints[0].false_positive_count, 0);

        // The next plan with the same title proposes it.
        let next = start(&test, "기말 보고서");
        assert_eq!(next.session.state, IntakeState::TypeDetection);
        let detected = next.session.detected_type.clone().unwrap();
        assert_eq!(detected.classification, Classification::Similar);
        assert_eq!(detected.template_id, Some(template.id.clone()));
        assert!(detected.confidence >= detection::WEAK_THRESHOLD);

        // Confirming it drafts the template's steps and times.
        let confirmed = run(&test, |unit| {
            intake::confirm_type(
                unit,
                &next.session.id,
                &TypeConfirmation::Similar {
                    template_id: template.id.clone(),
                },
                next.session.version,
            )
        })
        .unwrap();
        assert_eq!(confirmed.session.state, IntakeState::Decomposition);
        assert_eq!(confirmed.session.template_id, Some(template.id.clone()));
        let draft = confirmed.draft.clone().unwrap();
        assert_eq!(draft.steps, template.steps);
        assert!(draft.questions_remaining.is_empty());

        // Approved as it is: the template's times, `template` 0.6, and the
        // template as each task's context.
        let second = run(&test, |unit| {
            intake::approve_draft(unit, &next.session.id, confirmed.session.version)
        })
        .unwrap();
        let made = in_step_order(&second);
        assert_eq!(
            made.iter()
                .map(|task| task.title.as_str())
                .collect::<Vec<_>>(),
            ["자료 조사", "초안 쓰기", "도표 만들기", "다듬고 검토"]
        );
        assert_eq!(made[3].depends_on, [made[1].id.clone(), made[2].id.clone()]);
        assert!(made[1].splittable);
        for (task, step) in made.iter().zip(&template.steps) {
            let estimate = current(&test, task);
            assert_eq!(
                (estimate.p50_minutes, estimate.p90_minutes, estimate.method),
                (
                    step.estimate.p50_minutes,
                    step.estimate.p90_minutes,
                    EstimateMethod::Template
                ),
                "{}",
                step.key
            );
            assert!((estimate.confidence - 0.6).abs() < 1e-9);
            let context = test
                .app
                .store()
                .read(|connection| ohmydate_store::task_steps::get(connection, &task.id))
                .unwrap()
                .unwrap();
            assert_eq!(context.template_id, Some(template.id.clone()));
            assert_eq!(context.kind, step.kind);
        }

        // Turning it down counts against its fingerprint.
        let third = start(&test, "기말 보고서");
        run(&test, |unit| {
            intake::confirm_type(
                unit,
                &third.session.id,
                &TypeConfirmation::NotSimilar,
                third.session.version,
            )
        })
        .unwrap();
        assert_eq!(rejections(&test, &template.id), 1);
        assert_eq!(fingerprints(&test, &template.id)[0].false_positive_count, 1);
    }

    #[test]
    fn a_saved_template_also_drafts_after_the_interview() {
        let test = TestApp::new();
        let first = planned(&test, "기말 보고서", report_steps());
        let template = save(&test, &first.session.session.goal_id, Some("  보고서 틀 ")).unwrap();
        assert_eq!(template.name, "보고서 틀");
        // Detection reads the name: a title like it proposes the template.
        let open = run(&test, |unit| {
            intake::create_session(
                unit,
                &IntakeSessionCreate {
                    input: IntakeInput::titled("보고서 틀"),
                    ..IntakeSessionCreate::default()
                },
            )
        })
        .unwrap();
        assert_eq!(
            open.session
                .detected_type
                .as_ref()
                .and_then(|d| d.template_id.clone()),
            Some(template.id.clone())
        );
        let clarifying = run(&test, |unit| {
            intake::confirm_type(
                unit,
                &open.session.id,
                &TypeConfirmation::Similar {
                    template_id: template.id.clone(),
                },
                open.session.version,
            )
        })
        .unwrap();
        assert_eq!(clarifying.session.state, IntakeState::Clarification);
        // "모름" to every question ends the interview on assumptions.
        let view = not_known(&test, clarifying);
        assert_eq!(view.session.state, IntakeState::Decomposition);
        let draft = view.draft.unwrap();
        assert_eq!(draft.steps, template.steps);
        assert!(!draft.assumptions.is_empty(), "the assumptions stay");
    }

    #[test]
    fn a_template_deleted_before_the_draft_leaves_the_fixed_outline() {
        let test = TestApp::new();
        let first = planned(&test, "기말 보고서", report_steps());
        let template = save(&test, &first.session.session.goal_id, None).unwrap();
        let open = run(&test, |unit| {
            intake::create_session(
                unit,
                &IntakeSessionCreate {
                    input: IntakeInput::titled("기말 보고서"),
                    ..IntakeSessionCreate::default()
                },
            )
        })
        .unwrap();
        let clarifying = run(&test, |unit| {
            intake::confirm_type(
                unit,
                &open.session.id,
                &TypeConfirmation::Similar {
                    template_id: template.id.clone(),
                },
                open.session.version,
            )
        })
        .unwrap();
        run(&test, |unit| delete(unit, &template.id, template.version)).unwrap();
        let view = not_known(&test, clarifying);
        let draft = view.draft.unwrap();
        assert_eq!(
            draft.steps.iter().map(|step| step.kind).collect::<Vec<_>>(),
            [StepKind::Prep, StepKind::Work, StepKind::Review]
        );
        assert_eq!(draft.steps[1].title, "기말 보고서");
        // The session still names the template it confirmed.
        assert_eq!(view.session.template_id, Some(template.id));
    }

    #[test]
    fn renaming_rewrites_the_fingerprint_and_detection_follows() {
        let test = TestApp::new();
        let first = planned(&test, "기말 보고서", report_steps());
        let template = save(&test, &first.session.session.goal_id, None).unwrap();

        // The input is checked before the template is looked up.
        let unknown = test.ids().next_id();
        for bad in ["", "  ", "a\0b"] {
            let error =
                run(&test, |unit| rename(unit, &unknown, bad, Version::INITIAL)).unwrap_err();
            assert_eq!(paths(&error), ["/name"], "{bad:?}");
        }
        let long = "가".repeat(MAX_TEMPLATE_NAME_LENGTH + 1);
        let error = run(&test, |unit| {
            rename(unit, &template.id, &long, template.version)
        })
        .unwrap_err();
        assert_eq!(paths(&error), ["/name"]);
        let error = run(&test, |unit| {
            rename(unit, &unknown, "새 이름", Version::INITIAL)
        })
        .unwrap_err();
        assert!(matches!(
            domain(&error),
            DomainError::NotFound {
                resource: "task template",
                ..
            }
        ));
        let error = run(&test, |unit| {
            rename(unit, &template.id, "새 이름", Version::new(5).unwrap())
        })
        .unwrap_err();
        assert_eq!(domain(&error).code(), ProblemCode::VersionConflict);

        // The same name, trimmed, writes nothing.
        let same = run(&test, |unit| {
            rename(unit, &template.id, " 기말 보고서 ", template.version)
        })
        .unwrap();
        assert_eq!(same, template);

        let renamed = run(&test, |unit| {
            rename(unit, &template.id, "논문 초안", template.version)
        })
        .unwrap();
        assert_eq!(renamed.name, "논문 초안");
        assert_eq!(renamed.version.get(), 2);
        assert!(renamed.updated_at > template.updated_at);
        assert_eq!(renamed.steps, template.steps);
        assert_eq!(
            test.app.read(|unit| get(unit, &template.id)).unwrap(),
            renamed
        );
        let prints = fingerprints(&test, &template.id);
        assert_eq!(prints[0].tags, ["논문", "초안"]);
        assert!(prints[0].keywords.contains(&"논문".to_owned()));
        assert_eq!(prints[0].version.get(), 2);

        // Detection follows the new name.
        let by_new = start(&test, "논문 초안");
        assert_eq!(
            by_new.session.detected_type.unwrap().template_id,
            Some(template.id.clone())
        );
        let by_old = start(&test, "기말 보고서");
        assert_eq!(
            by_old.session.detected_type.unwrap().classification,
            Classification::New
        );
        // An old version is stale now.
        let error = run(&test, |unit| {
            rename(unit, &template.id, "또", template.version)
        })
        .unwrap_err();
        assert_eq!(domain(&error).code(), ProblemCode::VersionConflict);
    }

    #[test]
    fn deleting_a_template_keeps_what_was_planned_with_it() {
        let test = TestApp::new();
        let first = planned(&test, "기말 보고서", report_steps());
        let template = save(&test, &first.session.session.goal_id, None).unwrap();
        let next = start(&test, "기말 보고서");
        let confirmed = run(&test, |unit| {
            intake::confirm_type(
                unit,
                &next.session.id,
                &TypeConfirmation::Similar {
                    template_id: template.id.clone(),
                },
                next.session.version,
            )
        })
        .unwrap();
        let second = run(&test, |unit| {
            intake::approve_draft(unit, &next.session.id, confirmed.session.version)
        })
        .unwrap();
        let made = in_step_order(&second);
        let feedback = crate::estimation::tests::reviewed(&test, &made[1], 180);
        let waiting = start(&test, "기말 보고서");
        assert_eq!(waiting.session.state, IntakeState::TypeDetection);

        // Learning wrote its statistics: the template moved on.
        let learned = test.app.read(|unit| get(unit, &template.id)).unwrap();
        assert_eq!(learned.version.get(), 2);
        assert!(learned.stats.learned);
        let error = run(&test, |unit| delete(unit, &template.id, template.version)).unwrap_err();
        assert_eq!(domain(&error).code(), ProblemCode::VersionConflict);
        run(&test, |unit| delete(unit, &template.id, learned.version)).unwrap();

        // Gone from the catalog, detection and confirmation.
        let error = test.app.read(|unit| get(unit, &template.id)).unwrap_err();
        assert!(matches!(
            domain(&error),
            DomainError::NotFound {
                resource: "task template",
                ..
            }
        ));
        assert!(
            test.app
                .read(|unit| list(unit, &TemplateListQuery::default()))
                .unwrap()
                .items
                .is_empty()
        );
        assert!(fingerprints(&test, &template.id).is_empty());
        assert_eq!(
            start(&test, "기말 보고서")
                .session
                .detected_type
                .unwrap()
                .classification,
            Classification::New
        );
        let error = run(&test, |unit| {
            intake::confirm_type(
                unit,
                &waiting.session.id,
                &TypeConfirmation::Similar {
                    template_id: template.id.clone(),
                },
                waiting.session.version,
            )
        })
        .unwrap_err();
        assert!(matches!(
            domain(&error),
            DomainError::NotFound {
                resource: "task template",
                ..
            }
        ));
        let error = run(&test, |unit| delete(unit, &template.id, learned.version)).unwrap_err();
        assert!(matches!(domain(&error), DomainError::NotFound { .. }));
        // The row stays, deleted, at its next version.
        let (version, deleted): (i64, Option<i64>) = test
            .app
            .store()
            .read(|connection| {
                Ok::<_, ohmydate_store::StoreError>(connection.query_row(
                    "SELECT version, deleted_at FROM task_template WHERE id = ?1",
                    [template.id.as_str()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?)
            })
            .unwrap();
        assert_eq!(version, 3);
        assert!(deleted.is_some());

        // What was planned with it stays: tasks, their context, the sample,
        // and learning still groups the sample by the template.
        for task in &made {
            assert!(
                test.app
                    .read(|unit| crate::tasks::get(unit, &task.id))
                    .unwrap()
                    .is_some()
            );
        }
        let context = test
            .app
            .store()
            .read(|connection| ohmydate_store::task_steps::get(connection, &made[1].id))
            .unwrap()
            .unwrap();
        assert_eq!(context.template_id, Some(template.id.clone()));
        let profile = test.app.read(estimation::profile).unwrap();
        assert_eq!(profile.items.len(), 1);
        assert_eq!(profile.items[0].feedback_id, feedback.id);
        assert_eq!(profile.items[0].template_id, Some(template.id.clone()));
        assert!(
            profile
                .groups
                .iter()
                .any(|group| group.template_id == Some(template.id.clone()))
        );
        // A deleted template cannot be reset on its own.
        let error = run(&test, |unit| {
            estimation::reset(
                unit,
                &EstimationReset {
                    scope: ResetScope::Template,
                    template_id: Some(template.id.clone()),
                },
            )
        })
        .unwrap_err();
        assert_eq!(paths(&error), ["/templateId"]);
    }

    /// B11 could not reach the success of a template reset: nothing made a
    /// template. With a saved one it forgets that template's samples and
    /// learned statistics and leaves the rest.
    #[test]
    fn a_template_reset_forgets_only_that_templates_learning() {
        let test = TestApp::new();
        let first = planned(&test, "기말 보고서", report_steps());
        let template = save(&test, &first.session.session.goal_id, None).unwrap();
        let next = start(&test, "기말 보고서");
        let confirmed = run(&test, |unit| {
            intake::confirm_type(
                unit,
                &next.session.id,
                &TypeConfirmation::Similar {
                    template_id: template.id.clone(),
                },
                next.session.version,
            )
        })
        .unwrap();
        let second = run(&test, |unit| {
            intake::approve_draft(unit, &next.session.id, confirmed.session.version)
        })
        .unwrap();
        let made = in_step_order(&second);
        let old = in_step_order(&first);
        // Two samples of the template's tasks, one of the first plan's.
        let templated = [
            crate::estimation::tests::reviewed(&test, &made[0], 60),
            crate::estimation::tests::reviewed(&test, &made[1], 240),
        ];
        let plain = crate::estimation::tests::reviewed(&test, &old[0], 45);
        let learned = test.app.read(|unit| get(unit, &template.id)).unwrap();
        assert!(learned.stats.learned, "{:?}", learned.stats);
        assert_eq!(learned.stats.sample_count, Some(2));
        let before = test.app.read(estimation::profile).unwrap();
        assert_eq!(before.sample_count, 3);
        assert!(
            before
                .groups
                .iter()
                .any(|group| group.template_id == Some(template.id.clone()))
        );
        // The open step of the template's plan learned from its siblings.
        let corrected = current(&test, &made[2]);
        assert_ne!(corrected.method, EstimateMethod::Template);

        let after = run(&test, |unit| {
            estimation::reset(
                unit,
                &EstimationReset {
                    scope: ResetScope::Template,
                    template_id: Some(template.id.clone()),
                },
            )
        })
        .unwrap();
        assert_eq!(after.sample_count, 1);
        assert_eq!(
            after
                .items
                .iter()
                .map(|item| &item.feedback_id)
                .collect::<Vec<_>>(),
            [&plain.id]
        );
        assert!(
            !after
                .groups
                .iter()
                .any(|group| group.template_id == Some(template.id.clone()))
        );
        for sample in &templated {
            assert!(!after.items.iter().any(|item| item.feedback_id == sample.id));
        }
        let cleared = test.app.read(|unit| get(unit, &template.id)).unwrap();
        assert_eq!(cleared.stats, TemplateStats::default());
        assert_eq!(cleared.name, template.name, "the template itself stays");
        // Its open steps are back at their base: the template's times.
        let reset = current(&test, &made[2]);
        assert_eq!(
            (reset.p50_minutes, reset.p90_minutes),
            (
                template.steps[2].estimate.p50_minutes,
                template.steps[2].estimate.p90_minutes
            )
        );
        assert_eq!(count(&test, "estimation_feedback"), 3, "forgotten softly");
    }

    #[test]
    fn saving_refuses_what_a_draft_could_not_be_and_writes_nothing() {
        let test = TestApp::new();
        // The name is checked before the goal is looked up.
        let unknown = test.ids().next_id();
        for bad in [" ", "a\0b"] {
            let error = save(&test, &unknown, Some(bad)).unwrap_err();
            assert_eq!(paths(&error), ["/name"], "{bad:?}");
        }
        let error = save(&test, &unknown, None).unwrap_err();
        assert!(matches!(
            domain(&error),
            DomainError::NotFound {
                resource: "goal",
                ..
            }
        ));

        // A goal whose intake was never approved has no tasks.
        let empty = start(&test, "빈 목표");
        let error = save(&test, &empty.session.goal_id, None).unwrap_err();
        assert_eq!(paths(&error), ["/goalId"]);

        // Deleting the review leaves two steps without a review.
        let first = planned(
            &test,
            "짧은 일",
            vec![
                step("s1", "준비", StepKind::Prep, (30, 60), &[]),
                step("s2", "하기", StepKind::Work, (60, 90), &["s1"]),
                step("s3", "검토", StepKind::Review, (30, 45), &["s2"]),
            ],
        );
        let tasks = in_step_order(&first);
        run(&test, |unit| {
            crate::tasks::delete(unit, &tasks[2].id, tasks[2].version)
        })
        .unwrap();
        let error = save(&test, &first.session.session.goal_id, None).unwrap_err();
        assert_eq!(paths(&error), ["/steps", "/steps"]);

        // A step over 240 minutes would have to be split first.
        let second = planned(&test, "긴 일", report_steps());
        let long = in_step_order(&second);
        run(&test, |unit| {
            estimation::set_task_estimate(
                unit,
                &long[1].id,
                &TaskEstimateInput {
                    p50_minutes: 300,
                    p90_minutes: Some(400),
                },
                long[1].version,
            )
        })
        .unwrap();
        let error = save(&test, &second.session.session.goal_id, None).unwrap_err();
        assert_eq!(paths(&error), ["s2"]);

        assert_eq!(count(&test, "task_template"), 0);
        assert_eq!(count(&test, "task_type_fingerprint"), 0);
    }

    #[test]
    fn an_outline_keeps_dependencies_inside_the_goal_and_drops_deleted_tasks() {
        let test = TestApp::new();
        let first = planned(
            &test,
            "발표 준비",
            vec![
                step("s1", "자료 모으기", StepKind::Prep, (30, 60), &[]),
                step("s2", "슬라이드", StepKind::Work, (90, 150), &["s1"]),
                step("s3", "대본", StepKind::Work, (40, 60), &["s1"]),
                step("s4", "연습", StepKind::Buffer, (30, 30), &["s2", "s3"]),
                step("s5", "점검", StepKind::Review, (20, 30), &["s4"]),
            ],
        );
        let tasks = in_step_order(&first);
        // A task outside the goal that a step waits for is not a step.
        let outside = run(&test, |unit| {
            crate::tasks::create(
                unit,
                &ohmydate_domain::TaskCreate {
                    title: "장소 예약".into(),
                    ..ohmydate_domain::TaskCreate::default()
                },
            )
        })
        .unwrap();
        let mut depends_on = tasks[1].depends_on.clone();
        depends_on.push(outside.id.clone());
        run(&test, |unit| {
            crate::tasks::update(
                unit,
                &tasks[1].id,
                &TaskPatch {
                    depends_on: Some(depends_on),
                    splittable: Some(false),
                    ..TaskPatch::default()
                },
                tasks[1].version,
            )
        })
        .unwrap();
        // A deleted step goes, and the rest are numbered again.
        run(&test, |unit| {
            crate::tasks::delete(unit, &tasks[2].id, tasks[2].version)
        })
        .unwrap();
        // A finished step stays.
        let done = test
            .app
            .read(|unit| crate::tasks::get(unit, &tasks[0].id))
            .unwrap()
            .unwrap();
        run(&test, |unit| {
            crate::tasks::complete(unit, &done.id, done.version)
        })
        .unwrap();

        let template = save(&test, &first.session.session.goal_id, Some("발표")).unwrap();
        let outline: Vec<(&str, &str, Vec<&str>, bool)> = template
            .steps
            .iter()
            .map(|step| {
                (
                    step.key.as_str(),
                    step.title.as_str(),
                    step.depends_on.iter().map(String::as_str).collect(),
                    step.splittable,
                )
            })
            .collect();
        assert_eq!(
            outline,
            [
                ("s1", "자료 모으기", vec![], false),
                ("s2", "슬라이드", vec!["s1"], false),
                ("s3", "연습", vec!["s2"], false),
                ("s4", "점검", vec!["s3"], false),
            ]
        );
        assert_eq!(template.steps[2].kind, StepKind::Buffer);
        assert_eq!(template.steps[2].deliverable, "연습 결과");
        assert_eq!(template.steps[2].done_criteria, "연습 끝");
    }
}
