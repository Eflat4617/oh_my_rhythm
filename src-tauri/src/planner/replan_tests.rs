//! The replan commands below Tauri (PHASE3-PLAN B12, SERVER-SPEC §3.13):
//! a 다시 맞추기 request over the snake_case payloads with its candidate and
//! before side, its approval as the plan's next version made by `replan`,
//! an edited approval, rejection and the day's suppression with
//! `retry_after_sec`, expiry and superseding, the list's pages, the
//! refusals once anything moved since, while the extension is off, and
//! malformed input with its Korean messages.
use ohmydate_domain::{DomainError, SuppressionCause};
use serde_json::{json, Value};

use super::commands::{
    approve_candidate, approve_replan_proposal, complete_task, create_commitment, get_availability,
    get_replan_proposal, get_today, list_block_conflicts, list_blocks, list_open_tasks,
    list_replan_proposals, put_availability, reject_replan_proposal, request_replan_proposal,
};
use super::error::PlannerError;
use super::model::{
    PlannerAvailabilityPut, PlannerBlock, PlannerBlockPage, PlannerBlockQuery,
    PlannerCommitmentCreate, PlannerPlanBlock, PlannerPlanVersion, PlannerReplanProposal,
    PlannerReplanProposalPage, PlannerReplanQuery, PlannerReplanRequest, PlannerTask,
};
use super::plan_tests::{enabled, from, goal_plan, issue, planned_goal, weekdays, NOW, TWO_WEEKS};
use super::session_tests::approved;
use crate::storage::Store;

const HOUR_MS: i64 = 60 * 60_000;
/// A day after the store clock's start: when a proposal made then expires.
const TOMORROW: &str = "2026-11-14T12:00:00.000Z";
/// The day the seeded plan's blocks are on, a Monday in Seoul.
const MONDAY: &str = "2026-11-16";
/// A UUIDv7 no row has.
const UNKNOWN: &str = "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55";

/// The plan [`approved`] seeds: on Monday 2026-11-16 in Seoul the prep
/// 09:00–09:30, the work 09:40–11:10 and 11:20–12:50, the review
/// 13:00–13:30; each task waits for the one before it.
struct Seeded {
    version: PlannerPlanVersion,
    tasks: Vec<PlannerTask>,
}

impl Seeded {
    fn plan_id(&self) -> &str {
        &self.version.plan_id
    }

    fn title(&self, task_id: &str) -> Option<String> {
        self.tasks
            .iter()
            .find(|task| task.id == task_id)
            .map(|task| task.title.clone())
    }

    /// The plan's open tasks in id order: what a request affects by default.
    fn task_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.tasks.iter().map(|task| task.id.clone()).collect();
        ids.sort();
        ids
    }
}

fn seeded(store: &Store) -> Seeded {
    let (version, tasks) = approved(store);
    assert_eq!(spans(&version.blocks), seeded_spans());
    Seeded { version, tasks }
}

/// A second goal planned and approved beside [`seeded`]'s (DECISIONS D33):
/// its blocks fall on Tuesday 2026-11-17.
fn second_plan(store: &Store) -> PlannerPlanVersion {
    let (goal_id, _) = planned_goal(store, "중간 발표", "2026-11-19T18:00:00+09:00");
    let plan = goal_plan(store, &goal_id);
    approve_candidate(store, &plan.id, &plan.candidates[0].id, None, 2).unwrap()
}

fn span(start: &str, end: &str) -> (String, String) {
    (start.to_owned(), end.to_owned())
}

fn seeded_spans() -> Vec<(String, String)> {
    vec![
        span("2026-11-16T00:00:00.000Z", "2026-11-16T00:30:00.000Z"),
        span("2026-11-16T00:40:00.000Z", "2026-11-16T02:10:00.000Z"),
        span("2026-11-16T02:20:00.000Z", "2026-11-16T03:50:00.000Z"),
        span("2026-11-16T04:00:00.000Z", "2026-11-16T04:30:00.000Z"),
    ]
}

/// Where the blocks go once an appointment takes 09:40–11:10 on Monday:
/// the prep stays, the rest moves after it.
fn moved_spans() -> Vec<(String, String)> {
    vec![
        span("2026-11-16T00:00:00.000Z", "2026-11-16T00:30:00.000Z"),
        span("2026-11-16T02:10:00.000Z", "2026-11-16T03:40:00.000Z"),
        span("2026-11-16T03:50:00.000Z", "2026-11-16T05:20:00.000Z"),
        span("2026-11-16T05:30:00.000Z", "2026-11-16T06:00:00.000Z"),
    ]
}

fn spans(blocks: &[PlannerBlock]) -> Vec<(String, String)> {
    blocks
        .iter()
        .map(|block| span(&block.start_at, &block.end_at))
        .collect()
}

fn candidate_spans(proposal: &PlannerReplanProposal) -> Vec<(String, String)> {
    proposal
        .candidate
        .blocks
        .iter()
        .map(|block| span(&block.start_at, &block.end_at))
        .collect()
}

fn before_spans(proposal: &PlannerReplanProposal) -> Vec<(String, String)> {
    proposal
        .before
        .as_ref()
        .unwrap()
        .blocks
        .iter()
        .map(|block| span(&block.start_at, &block.end_at))
        .collect()
}

/// An appointment over the seeded plan's first work block; the
/// availability version becomes 3.
fn appointment(store: &Store) {
    create_commitment(
        store,
        &from::<PlannerCommitmentCreate>(json!({
            "title": "치과",
            "start_at": "2026-11-16T00:40:00.000Z",
            "end_at": "2026-11-16T02:10:00.000Z",
            "time_zone": "Asia/Seoul"
        })),
    )
    .unwrap();
}

fn request(store: &Store, value: Value) -> Result<PlannerReplanProposal, PlannerError> {
    request_replan_proposal(store, &from::<PlannerReplanRequest>(value))
}

fn ask(
    store: &Store,
    plan_id: &str,
    reason: Option<&str>,
) -> Result<PlannerReplanProposal, PlannerError> {
    match reason {
        Some(reason) => request(store, json!({ "plan_id": plan_id, "reason": reason })),
        None => request(store, json!({ "plan_id": plan_id })),
    }
}

fn approve(
    store: &Store,
    proposal: &PlannerReplanProposal,
) -> Result<PlannerPlanVersion, PlannerError> {
    approve_replan_proposal(store, &proposal.id, None, proposal.availability_version)
}

fn approve_edit(
    store: &Store,
    proposal: &PlannerReplanProposal,
    blocks: Value,
) -> Result<PlannerPlanVersion, PlannerError> {
    let blocks: Vec<PlannerPlanBlock> = from(blocks);
    approve_replan_proposal(
        store,
        &proposal.id,
        Some(&blocks),
        proposal.availability_version,
    )
}

fn reject(
    store: &Store,
    proposal: &PlannerReplanProposal,
    reason: Option<&str>,
) -> Result<PlannerReplanProposal, PlannerError> {
    reject_replan_proposal(store, &proposal.id, reason, proposal.version)
}

fn get(store: &Store, id: &str) -> Result<PlannerReplanProposal, PlannerError> {
    get_replan_proposal(store, id)
}

fn list(store: &Store, value: Value) -> Result<PlannerReplanProposalPage, PlannerError> {
    list_replan_proposals(store, &from::<PlannerReplanQuery>(value))
}

fn listed_ids(store: &Store, value: Value) -> Vec<String> {
    list(store, value)
        .unwrap()
        .items
        .into_iter()
        .map(|proposal| proposal.id)
        .collect()
}

/// The approved blocks in force over the plan's two weeks, by start.
fn in_force(store: &Store) -> Vec<PlannerBlock> {
    let page: PlannerBlockPage = list_blocks(
        store,
        &from::<PlannerBlockQuery>(json!({ "from": NOW, "to": TWO_WEEKS })),
    )
    .unwrap();
    assert_eq!(page.next_cursor, None);
    page.items
}

fn plan_version(store: &Store) -> u32 {
    let today = get_today(store, Some(MONDAY)).unwrap();
    assert_eq!(today.plans.len(), 1);
    today.plans[0].version
}

fn said(error: &PlannerError) -> (&'static str, &str) {
    (error.code, error.message.as_str())
}

fn keys(value: &Value) -> Vec<&str> {
    let mut keys: Vec<&str> = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    keys
}

const FORBIDDEN: (&str, &str) = ("forbidden", "계획 확장 기능이 꺼져 있습니다.");
const SUPPRESSED: &str =
    "이 계획에서 같은 이유의 제안을 거절한 지 하루가 지나지 않았습니다. 나중에 다시 요청해 주세요.";
const DAY_USED: &str = "오늘은 다시 맞추기 제안을 더 받을 수 없습니다. 내일 다시 요청해 주세요.";

#[test]
fn a_request_proposes_the_plans_schedule_without_changing_a_block() {
    let (_directory, store, _clock) = enabled();
    let seeded = seeded(&store);
    let before = in_force(&store);

    let proposal = ask(&store, seeded.plan_id(), None).unwrap();
    let value = serde_json::to_value(&proposal).unwrap();
    // The policy, the English explanation and the owner are not sent.
    assert_eq!(
        keys(&value),
        [
            "availability_version",
            "base_plan_version",
            "base_plan_version_id",
            "before",
            "candidate",
            "created_at",
            "expires_at",
            "id",
            "plan_id",
            "state",
            "trigger",
            "version"
        ]
    );
    assert_eq!(
        keys(&value["candidate"]),
        [
            "blocks",
            "bound",
            "changed_blocks",
            "explanation_items",
            "flags",
            "metrics"
        ]
    );
    assert_eq!(
        value["trigger"],
        json!({
            "kind": "user_request",
            "reason": "user_request",
            "detected_at": NOW,
            "affected_task_ids": seeded.task_ids()
        })
    );
    assert_eq!(
        (
            proposal.plan_id.as_str(),
            proposal.state,
            proposal.base_plan_version_id.as_str(),
            proposal.base_plan_version,
            proposal.availability_version,
            proposal.expires_at.as_str(),
            proposal.version,
            proposal.created_at.as_str(),
        ),
        (
            seeded.plan_id(),
            "pending",
            seeded.version.id.as_str(),
            2,
            2,
            TOMORROW,
            1,
            NOW
        )
    );

    // The before side is the plan's blocks as they stand, with their titles.
    let side = proposal.before.as_ref().unwrap();
    assert_eq!(side.captured_at, NOW);
    assert_eq!(side.blocks.len(), seeded.version.blocks.len());
    for (shown, block) in side.blocks.iter().zip(&seeded.version.blocks) {
        assert_eq!(
            (
                shown.id.as_str(),
                shown.plan_version_id.as_str(),
                shown.task_id.as_str(),
                shown.start_at.as_str(),
                shown.end_at.as_str(),
                shown.locked,
                shown.status,
                shown.version,
            ),
            (
                block.id.as_str(),
                block.plan_version_id.as_str(),
                block.task_id.as_str(),
                block.start_at.as_str(),
                block.end_at.as_str(),
                block.locked,
                block.status,
                block.version,
            )
        );
        assert_eq!(shown.title, seeded.title(&block.task_id));
    }
    let slack = &side.metrics.task_slack;
    assert_eq!(slack.len(), 3);
    for task in slack {
        assert_eq!(task.due_at, "2026-11-20T09:00:00.000Z");
        assert_eq!(task.title, seeded.title(&task.task_id));
        assert!(task.slack_min > 0.0, "{task:?}");
    }
    assert_eq!(side.metrics.total_focus_min, 240.0);

    // Nothing stands in the way, so the candidate is the plan as it is.
    assert_eq!(candidate_spans(&proposal), seeded_spans());
    assert_eq!(
        (
            proposal.candidate.changed_blocks,
            proposal.candidate.flags.len()
        ),
        (0, 0)
    );
    for block in &proposal.candidate.blocks {
        assert_eq!(block.title, seeded.title(&block.task_id));
    }
    let codes: Vec<&str> = proposal
        .candidate
        .explanation_items
        .iter()
        .map(|item| item.code.as_str())
        .collect();
    assert!(codes.contains(&"policy_summary"), "{codes:?}");

    // A proposal changes no block and leaves the plan's version.
    assert_eq!(in_force(&store), before);
    assert_eq!(plan_version(&store), 2);
    assert_eq!(get(&store, &proposal.id).unwrap(), proposal);
    let page = list(&store, json!({})).unwrap();
    assert_eq!((page.items, page.next_cursor), (vec![proposal], None));
}

#[test]
fn an_approved_proposal_moves_the_blocks_off_an_appointment_as_a_replan_version() {
    let (_directory, store, _clock) = enabled();
    let seeded = seeded(&store);
    appointment(&store);
    let before = in_force(&store);

    let proposal = ask(&store, seeded.plan_id(), Some("commitment_overlap")).unwrap();
    assert_eq!(
        (
            proposal.trigger.kind,
            proposal.trigger.reason,
            proposal.availability_version
        ),
        ("user_request", "commitment_overlap", 3)
    );
    assert_eq!(before_spans(&proposal), seeded_spans());
    assert_eq!(candidate_spans(&proposal), moved_spans());
    assert_eq!(proposal.candidate.changed_blocks, 6);
    assert_eq!(in_force(&store), before);

    let approved = approve(&store, &proposal).unwrap();
    assert_eq!(
        (
            approved.plan_id.as_str(),
            approved.seq,
            approved.candidate_id.as_deref(),
            approved.created_by,
            approved.availability_version,
        ),
        (seeded.plan_id(), 2, None, "replan", 3)
    );
    assert_eq!(spans(&approved.blocks), moved_spans());
    for block in &approved.blocks {
        assert_eq!(
            (
                block.plan_version_id.as_str(),
                block.status,
                block.locked,
                block.version
            ),
            (approved.id.as_str(), "planned", false, 1)
        );
        assert!(before.iter().all(|old| old.id != block.id), "{block:?}");
    }
    assert_eq!(in_force(&store), approved.blocks);
    assert_eq!(plan_version(&store), 3);
    let now = get(&store, &proposal.id).unwrap();
    assert_eq!((now.state, now.version), ("approved", 2));

    let again = approve(&store, &proposal).unwrap_err();
    assert_eq!(
        said(&again),
        (
            "proposal_state_conflict",
            "이미 승인한 제안입니다. 제안을 다시 불러와 주세요."
        )
    );
    assert_eq!(again.retry_after_sec, None);
}

#[test]
fn an_edited_approval_takes_the_edit_and_its_faults_point_back_to_the_proposal() {
    let (_directory, store, clock) = enabled();
    let seeded = seeded(&store);
    appointment(&store);
    let proposal = ask(&store, seeded.plan_id(), Some("commitment_overlap")).unwrap();
    let edit = |index: usize, start: &str, end: &str| -> Value {
        let mut blocks = serde_json::to_value(&proposal.candidate.blocks).unwrap();
        for block in blocks.as_array_mut().unwrap() {
            block.as_object_mut().unwrap().remove("title");
        }
        blocks[index]["start_at"] = json!(start);
        blocks[index]["end_at"] = json!(end);
        blocks
    };
    let before = in_force(&store);

    // Back over the appointment: the schedule's rules are broken.
    let broken = approve_edit(
        &store,
        &proposal,
        edit(1, "2026-11-16T00:40:00.000Z", "2026-11-16T02:10:00.000Z"),
    )
    .unwrap_err();
    assert_eq!(
        said(&broken),
        (
            "constraint_violation",
            "이 제안대로 바꾸면 다른 일정이나 시간 조건과 맞지 않습니다. 다시 맞추기를 다시 요청해 주세요."
        )
    );
    assert!(
        broken
            .violations
            .iter()
            .any(|violation| violation.message_code == "h1_commitment_overlap"),
        "{broken:?}"
    );
    // An hour later the plan's first half hour is inside its horizon and past.
    clock.advance_ms(HOUR_MS);
    let past =
        approve_edit(&store, &proposal, edit(0, NOW, "2026-11-13T12:30:00.000Z")).unwrap_err();
    assert_eq!(
        issue(past),
        (
            "/edited_blocks/0".to_owned(),
            "지난 시각에는 블록을 둘 수 없습니다. 지금 이후로 옮겨 주세요.".to_owned()
        )
    );
    let backwards = approve_edit(
        &store,
        &proposal,
        edit(0, "2026-11-16T00:30:00.000Z", "2026-11-16T00:00:00.000Z"),
    )
    .unwrap_err();
    assert_eq!(
        issue(backwards),
        (
            "/edited_blocks/0".to_owned(),
            "블록이 끝나는 시각은 시작 시각보다 늦어야 합니다.".to_owned()
        )
    );
    let not_ours =
        "이 계획에서 아직 끝나지 않은 할 일의 블록만 둘 수 있습니다. 제안을 다시 불러와 주세요.";
    let mut stranger = edit(0, "2026-11-16T00:00:00.000Z", "2026-11-16T00:30:00.000Z");
    stranger[0]["task_id"] = json!(UNKNOWN);
    assert_eq!(
        issue(approve_edit(&store, &proposal, stranger).unwrap_err()),
        ("/edited_blocks/0".to_owned(), not_ours.to_owned())
    );
    let mut malformed = edit(0, "2026-11-16T00:00:00.000Z", "2026-11-16T00:30:00.000Z");
    malformed[0]["task_id"] = json!("prep");
    assert_eq!(
        issue(approve_edit(&store, &proposal, malformed).unwrap_err()),
        ("/edited_blocks/0/task_id".to_owned(), not_ours.to_owned())
    );
    let many: Vec<Value> = (0..5_001)
        .map(|_| json!({ "task_id": UNKNOWN, "start_at": NOW, "end_at": TWO_WEEKS }))
        .collect();
    assert_eq!(
        issue(approve_edit(&store, &proposal, json!(many)).unwrap_err()),
        (
            "/edited_blocks".to_owned(),
            "블록은 5,000개까지 보낼 수 있습니다.".to_owned()
        )
    );
    // Nothing of the refused approvals was written.
    assert_eq!(in_force(&store), before);
    assert_eq!(get(&store, &proposal.id).unwrap().state, "pending");

    // The review ten minutes later than proposed.
    let approved = approve_edit(
        &store,
        &proposal,
        edit(3, "2026-11-16T05:40:00.000Z", "2026-11-16T06:10:00.000Z"),
    )
    .unwrap();
    let mut expected = moved_spans();
    expected[3] = span("2026-11-16T05:40:00.000Z", "2026-11-16T06:10:00.000Z");
    assert_eq!(spans(&approved.blocks), expected);
    assert_eq!(approved.created_by, "replan");
    assert_eq!(in_force(&store), approved.blocks);
}

#[test]
fn a_rejection_holds_its_reason_back_for_a_day_and_two_proposals_fill_the_day() {
    let (_directory, store, clock) = enabled();
    let seeded = seeded(&store);
    let first = ask(&store, seeded.plan_id(), None).unwrap();

    let stale = reject_replan_proposal(&store, &first.id, None, 2).unwrap_err();
    assert_eq!(stale.code, "version_conflict");
    let rejected = reject(&store, &first, Some("이번 주는 바빠요")).unwrap();
    assert_eq!((rejected.state, rejected.version), ("rejected", 2));
    // The person's reason is kept with the row and never sent back.
    assert!(!serde_json::to_string(&rejected).unwrap().contains("바빠요"));
    assert_eq!(get(&store, &first.id).unwrap(), rejected);
    let refused = "이미 거절한 제안입니다. 제안을 다시 불러와 주세요.";
    assert_eq!(
        said(&reject(&store, &rejected, None).unwrap_err()),
        ("proposal_state_conflict", refused)
    );
    assert_eq!(
        said(&approve(&store, &rejected).unwrap_err()),
        ("proposal_state_conflict", refused)
    );

    // The reason is held back a day, whether or not the request names it.
    for reason in [None, Some("user_request")] {
        let held = ask(&store, seeded.plan_id(), reason).unwrap_err();
        assert_eq!(said(&held), ("replan_suppressed", SUPPRESSED));
        assert_eq!(held.retry_after_sec, Some(24 * 60 * 60));
        assert_eq!(
            serde_json::to_value(&held).unwrap(),
            json!({
                "code": "replan_suppressed",
                "message": SUPPRESSED,
                "issues": [],
                "retry_after_sec": 86_400
            })
        );
    }
    // Another reason is not; it makes the day's second proposal.
    ask(&store, seeded.plan_id(), Some("dependency_change")).unwrap();
    let full = ask(&store, seeded.plan_id(), Some("commitment_overlap")).unwrap_err();
    // 21:00 in Seoul: the day ends in three hours.
    assert_eq!(
        (said(&full), full.retry_after_sec),
        (("replan_suppressed", DAY_USED), Some(3 * 60 * 60))
    );

    // Saturday in Seoul: a new day, but the rejection still holds.
    clock.advance_ms(3 * HOUR_MS);
    ask(&store, seeded.plan_id(), Some("commitment_overlap")).unwrap();
    let held = ask(&store, seeded.plan_id(), None).unwrap_err();
    assert_eq!(
        (said(&held), held.retry_after_sec),
        (("replan_suppressed", SUPPRESSED), Some(21 * 60 * 60))
    );
    // A day after the rejection the reason may be asked for again.
    clock.advance_ms(21 * HOUR_MS);
    assert_eq!(
        ask(&store, seeded.plan_id(), None).unwrap().state,
        "pending"
    );
}

// DECISIONS D34: a rejection holds back its own plan only and a request
// supersedes only its own plan's pending proposal, while the day's two
// proposals count every plan.
#[test]
fn holds_and_superseding_go_by_plan_and_the_days_cap_by_owner() {
    let (_directory, store, clock) = enabled();
    let seeded = seeded(&store);
    let first = seeded.plan_id().to_owned();
    let second = second_plan(&store).plan_id;

    let mine = ask(&store, &first, None).unwrap();
    reject(&store, &mine, None).unwrap();
    let held = ask(&store, &first, None).unwrap_err();
    assert_eq!(said(&held), ("replan_suppressed", SUPPRESSED));
    let theirs = ask(&store, &second, None).unwrap();
    assert_eq!(
        (theirs.plan_id.as_str(), theirs.state),
        (second.as_str(), "pending")
    );
    let full = ask(&store, &second, Some("dependency_change")).unwrap_err();
    assert_eq!(
        (said(&full), full.retry_after_sec),
        (("replan_suppressed", DAY_USED), Some(3 * 60 * 60))
    );

    // The next day each plan keeps its own pending proposal of a reason.
    clock.advance_ms(3 * HOUR_MS);
    let ours = ask(&store, &first, Some("dependency_change")).unwrap();
    let other = ask(&store, &second, Some("dependency_change")).unwrap();
    assert_eq!(get(&store, &ours.id).unwrap().state, "pending");
    assert_eq!(get(&store, &other.id).unwrap().state, "pending");
    assert_eq!(get(&store, &theirs.id).unwrap().state, "pending");
}

#[test]
fn stale_proposals_expire_and_refuse_their_approval() {
    let (_directory, store, clock) = enabled();
    let seeded = seeded(&store);
    let first = ask(&store, seeded.plan_id(), None).unwrap();

    // A day later, before anything expired it.
    clock.advance_ms(24 * HOUR_MS);
    assert_eq!(
        said(&approve(&store, &first).unwrap_err()),
        (
            "proposal_state_conflict",
            "만든 지 하루가 지난 제안입니다. 다시 맞추기를 다시 요청해 주세요."
        )
    );
    let expired = get(&store, &first.id).unwrap();
    assert_eq!((expired.state, expired.version), ("expired", 2));
    let gone = "기한이 지났거나 그사이 계획이 바뀐 제안입니다. 다시 맞추기를 다시 요청해 주세요.";
    assert_eq!(
        said(&approve(&store, &expired).unwrap_err()),
        ("proposal_state_conflict", gone)
    );
    assert_eq!(
        listed_ids(&store, json!({ "state": "pending" })),
        Vec::<String>::new()
    );
    assert_eq!(
        listed_ids(&store, json!({ "state": "expired" })),
        [first.id.as_str()]
    );

    // Two proposals of the plan; approving one moves the plan's version.
    let second = ask(&store, seeded.plan_id(), None).unwrap();
    let third = ask(&store, seeded.plan_id(), Some("dependency_change")).unwrap();
    approve(&store, &third).unwrap();
    assert_eq!(
        said(&approve(&store, &second).unwrap_err()),
        (
            "proposal_state_conflict",
            "그사이 계획이 바뀌었습니다. 다시 맞추기를 다시 요청해 주세요."
        )
    );
    let states: Vec<(String, &str)> = list(&store, json!({}))
        .unwrap()
        .items
        .into_iter()
        .map(|proposal| (proposal.id, proposal.state))
        .collect();
    assert_eq!(
        states,
        [
            (third.id, "approved"),
            (second.id, "expired"),
            (first.id, "expired")
        ]
    );
}

#[test]
fn a_finished_tasks_blocks_make_its_pending_proposal_unapprovable() {
    let (_directory, store, _clock) = enabled();
    let seeded = seeded(&store);
    let proposal = ask(&store, seeded.plan_id(), None).unwrap();
    let review = seeded.version.blocks[3].task_id.clone();
    let open = list_open_tasks(&store, None).unwrap();
    let task = open.iter().find(|task| task.id == review).unwrap();
    complete_task(&store, &task.id, task.version).unwrap();

    // Finishing the task released its blocks but kept the plan's version,
    // so the proposal is still pending and names a task the plan no longer
    // places.
    assert_eq!(get(&store, &proposal.id).unwrap().state, "pending");
    assert_eq!(
        said(&approve(&store, &proposal).unwrap_err()),
        (
            "proposal_state_conflict",
            "제안에 든 할 일이 그사이 끝났거나 삭제되었습니다. 다시 맞추기를 다시 요청해 주세요."
        )
    );
}

#[test]
fn a_request_with_the_same_reason_supersedes_the_pending_one_and_the_list_pages() {
    let (_directory, store, _clock) = enabled();
    let seeded = seeded(&store);
    let first = ask(&store, seeded.plan_id(), None).unwrap();
    let second = ask(&store, seeded.plan_id(), None).unwrap();

    let replaced = get(&store, &first.id).unwrap();
    assert_eq!((replaced.state, replaced.version), ("superseded", 2));
    assert_eq!(
        said(&approve(&store, &replaced).unwrap_err()),
        (
            "proposal_state_conflict",
            "새 제안으로 바뀐 제안입니다. 제안을 다시 불러와 주세요."
        )
    );

    let page = list(&store, json!({ "limit": 1 })).unwrap();
    assert_eq!(page.items, [get(&store, &second.id).unwrap()]);
    let next = list(
        &store,
        json!({ "limit": 1, "cursor": page.next_cursor.unwrap() }),
    )
    .unwrap();
    assert_eq!((next.items, next.next_cursor), (vec![replaced], None));
    assert_eq!(
        listed_ids(&store, json!({ "state": "superseded" })),
        [first.id.as_str()]
    );
    assert_eq!(
        listed_ids(&store, json!({ "state": "pending" })),
        [second.id.as_str()]
    );
    assert_eq!(listed_ids(&store, json!({})), [second.id, first.id]);
}

#[test]
fn approval_is_refused_once_the_hours_changed() {
    let (_directory, store, _clock) = enabled();
    let seeded = seeded(&store);
    let proposal = ask(&store, seeded.plan_id(), None).unwrap();
    let hours = get_availability(&store).unwrap();
    let mut value = serde_json::to_value(&hours).unwrap();
    value.as_object_mut().unwrap().remove("version");
    value["prefs"]["max_daily_focus_min"] = json!(300);
    put_availability(
        &store,
        &from::<PlannerAvailabilityPut>(value),
        hours.version,
    )
    .unwrap();

    let changed = (
        "availability_changed",
        "그사이 가용 시간이 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.",
    );
    assert_eq!(said(&approve(&store, &proposal).unwrap_err()), changed);
    // The current tag does not help: the proposal was made for other hours.
    let current = get_availability(&store).unwrap().version;
    assert_eq!(
        said(&approve_replan_proposal(&store, &proposal.id, None, current).unwrap_err()),
        changed
    );
}

#[test]
fn writes_are_refused_while_the_extension_is_off_and_reads_still_work() {
    let (_directory, store, _clock) = enabled();
    let seeded = seeded(&store);
    let proposal = ask(&store, seeded.plan_id(), None).unwrap();
    store.set_enabled("planner", false).unwrap();

    assert_eq!(
        said(&ask(&store, seeded.plan_id(), None).unwrap_err()),
        FORBIDDEN
    );
    assert_eq!(said(&approve(&store, &proposal).unwrap_err()), FORBIDDEN);
    assert_eq!(
        said(&reject(&store, &proposal, None).unwrap_err()),
        FORBIDDEN
    );
    assert_eq!(get(&store, &proposal.id).unwrap(), proposal);
    assert_eq!(listed_ids(&store, json!({})), [proposal.id.as_str()]);

    store.set_enabled("planner", true).unwrap();
    assert_eq!(approve(&store, &proposal).unwrap().created_by, "replan");
}

#[test]
fn missing_plans_and_proposals_and_unapproved_plans_are_named_in_korean() {
    let (_directory, store, _clock) = enabled();
    weekdays(&store);
    let (goal_id, _tasks) = planned_goal(&store, "기말 보고서", "2026-11-20T18:00:00+09:00");
    let draft = goal_plan(&store, &goal_id);
    assert_eq!(
        said(&ask(&store, &draft.id, None).unwrap_err()),
        (
            "proposal_state_conflict",
            "승인한 일정이 없는 계획은 다시 맞출 수 없습니다. 먼저 일정을 승인해 주세요."
        )
    );
    assert_eq!(
        said(&ask(&store, UNKNOWN, None).unwrap_err()),
        (
            "not_found",
            "계획을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다."
        )
    );
    let missing = (
        "not_found",
        "다시 맞추기 제안을 찾을 수 없습니다. 제안을 다시 불러와 주세요.",
    );
    assert_eq!(said(&get(&store, UNKNOWN).unwrap_err()), missing);
    assert_eq!(
        said(&reject_replan_proposal(&store, UNKNOWN, None, 1).unwrap_err()),
        missing
    );
    assert_eq!(
        said(&approve_replan_proposal(&store, UNKNOWN, None, 2).unwrap_err()),
        missing
    );
}

#[test]
fn malformed_input_is_refused_with_korean_messages() {
    let (_directory, store, _clock) = enabled();
    let seeded = seeded(&store);
    let plan = seeded.plan_id();
    let refused = |result: Result<PlannerReplanProposal, PlannerError>| {
        let (path, message) = issue(result.unwrap_err());
        assert!(!message.is_ascii(), "{message}");
        (path, message)
    };
    let pair = |path: &str, message: &str| (path.to_owned(), message.to_owned());

    assert_eq!(
        refused(get(&store, "nope")),
        pair("id", "고른 항목을 찾을 수 없습니다. 다시 골라 주세요.")
    );
    assert_eq!(
        refused(request(&store, json!({ "plan_id": "plan" }))),
        pair(
            "/plan_id",
            "다시 맞출 계획을 찾을 수 없습니다. 다시 골라 주세요."
        )
    );
    assert_eq!(
        refused(ask(&store, plan, Some("soon"))),
        pair("/reason", "다시 맞추는 이유를 확인해 주세요.")
    );
    let count = pair(
        "/affected_task_ids",
        "다시 맞출 할 일은 1개에서 500개까지 고를 수 있습니다.",
    );
    assert_eq!(
        refused(request(
            &store,
            json!({ "plan_id": plan, "affected_task_ids": [] })
        )),
        count
    );
    assert_eq!(
        refused(request(
            &store,
            json!({ "plan_id": plan, "affected_task_ids": vec![UNKNOWN; 501] })
        )),
        count
    );
    let not_open = "이 계획에서 아직 끝나지 않은 할 일만 고를 수 있습니다. 다시 골라 주세요.";
    assert_eq!(
        refused(request(
            &store,
            json!({ "plan_id": plan, "affected_task_ids": ["prep"] })
        )),
        pair("/affected_task_ids/0", not_open)
    );
    assert_eq!(
        refused(request(
            &store,
            json!({ "plan_id": plan, "affected_task_ids": [seeded.tasks[0].id, UNKNOWN] })
        )),
        pair("/affected_task_ids/1", not_open)
    );
    assert!(serde_json::from_value::<PlannerReplanRequest>(
        json!({ "plan_id": plan, "kind": "user_request" })
    )
    .is_err());

    // A rejection's reason is checked before the proposal is looked up.
    assert_eq!(
        refused(reject_replan_proposal(
            &store,
            UNKNOWN,
            Some(&"가".repeat(501)),
            1
        )),
        pair("/reason", "거절 이유는 500자까지 쓸 수 있습니다.")
    );
    assert_eq!(
        refused(reject_replan_proposal(&store, UNKNOWN, Some("a\0b"), 1)),
        pair("/reason", "거절 이유에 쓸 수 없는 문자가 있습니다.")
    );
    assert_eq!(
        refused(reject_replan_proposal(&store, UNKNOWN, None, 0)),
        pair("expected_version", "버전을 확인해 주세요.")
    );
    assert_eq!(
        issue(approve_replan_proposal(&store, UNKNOWN, None, 0).unwrap_err()),
        pair("expected_version", "버전을 확인해 주세요.")
    );

    let listed = |value: Value| issue(list(&store, value).unwrap_err());
    assert_eq!(
        listed(json!({ "state": "open" })),
        pair("/state", "제안 상태를 확인해 주세요.")
    );
    let paging = "목록을 이어서 불러오지 못했습니다. 처음부터 다시 불러와 주세요.";
    assert_eq!(listed(json!({ "limit": 0 })), pair("/limit", paging));
    assert_eq!(listed(json!({ "limit": 101 })), pair("/limit", paging));
    assert_eq!(listed(json!({ "cursor": "x" })), pair("/cursor", paging));
    // Nothing was proposed by the refused requests.
    assert_eq!(listed_ids(&store, json!({})), Vec::<String>::new());
}

#[test]
fn replan_errors_speak_korean_and_carry_the_wait_only_when_held_back() {
    let held = |cause| {
        PlannerError::from(DomainError::ReplanSuppressed {
            cause,
            retry_after_sec: 5,
        })
    };
    assert_eq!(
        serde_json::to_value(held(SuppressionCause::DailyCap)).unwrap(),
        json!({
            "code": "replan_suppressed",
            "message": DAY_USED,
            "issues": [],
            "retry_after_sec": 5
        })
    );
    assert_eq!(held(SuppressionCause::Suppressed).message, SUPPRESSED);
    assert_eq!(
        keys(&serde_json::to_value(PlannerError::disabled()).unwrap()),
        ["code", "issues", "message"]
    );

    // Every 409 the core gives a proposal, by its English reason.
    for (reason, message) in [
        (
            "the plan has no approved version to replan",
            "승인한 일정이 없는 계획은 다시 맞출 수 없습니다. 먼저 일정을 승인해 주세요.",
        ),
        (
            "the proposal is approved, not pending",
            "이미 승인한 제안입니다. 제안을 다시 불러와 주세요.",
        ),
        (
            "the proposal is rejected, not pending",
            "이미 거절한 제안입니다. 제안을 다시 불러와 주세요.",
        ),
        (
            "the proposal is superseded, not pending",
            "새 제안으로 바뀐 제안입니다. 제안을 다시 불러와 주세요.",
        ),
        (
            "the proposal is expired, not pending",
            "기한이 지났거나 그사이 계획이 바뀐 제안입니다. 다시 맞추기를 다시 요청해 주세요.",
        ),
        (
            "the proposal has expired",
            "만든 지 하루가 지난 제안입니다. 다시 맞추기를 다시 요청해 주세요.",
        ),
        (
            "the plan version changed since the proposal was created",
            "그사이 계획이 바뀌었습니다. 다시 맞추기를 다시 요청해 주세요.",
        ),
        (
            "the proposal is stale: a proposed block has already started",
            "제안한 블록 가운데 이미 시작 시각이 지난 것이 있습니다. 다시 맞추기를 다시 요청해 주세요.",
        ),
        (
            "the proposal references a task that is no longer schedulable",
            "제안에 든 할 일이 그사이 끝났거나 삭제되었습니다. 다시 맞추기를 다시 요청해 주세요.",
        ),
        (
            "a pending proposal with this reason already exists",
            "같은 이유로 기다리는 제안이 이미 있습니다. 그 제안을 먼저 확인해 주세요.",
        ),
    ] {
        let error = PlannerError::from(DomainError::ProposalStateConflict(reason.into()));
        assert_eq!(said(&error), ("proposal_state_conflict", message), "{reason}");
        assert_eq!(error.retry_after_sec, None);
    }
    assert_eq!(
        said(&PlannerError::from(DomainError::IllegalTransition(
            "the scheduler returned no replan candidate".into()
        ))),
        (
            "illegal_transition",
            "지금 가용 시간으로는 다시 맞출 일정을 만들 수 없습니다. 가용 시간이나 계획 기간을 확인해 주세요."
        )
    );
    // Outside the replan commands a constraint violation keeps its message.
    assert_ne!(
        PlannerError::from(DomainError::ConstraintViolation(Vec::new())).message,
        PlannerError::replan(DomainError::ConstraintViolation(Vec::new())).message
    );
}

/// DECISIONS D47: the seeded goal's work block lies over an appointment.
/// The second goal's 다시 맞추기 is not refused for it, the conflict read
/// names the seeded goal, and its request goes through a full day.
#[test]
fn another_goals_block_over_an_appointment_refuses_nothing_of_this_goal() {
    let (_directory, store, _clock) = enabled();
    let seeded = seeded(&store);
    let second = second_plan(&store);
    let appointment = create_commitment(
        &store,
        &from::<PlannerCommitmentCreate>(json!({
            "title": "치과",
            "start_at": "2026-11-16T00:40:00.000Z",
            "end_at": "2026-11-16T02:10:00.000Z",
            "time_zone": "Asia/Seoul"
        })),
    )
    .unwrap();

    // The read names the seeded goal, its one block and its task.
    let conflicts =
        list_block_conflicts(&store, Some(std::slice::from_ref(&appointment.id))).unwrap();
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    let conflict = &conflicts[0];
    assert_eq!(conflict.plan_id, seeded.plan_id());
    assert_eq!(conflict.goal_title.as_deref(), Some("기말 보고서"));
    assert_eq!(conflict.task_title, None);
    assert_eq!(conflict.block_count, 1);
    assert_eq!(conflict.first_start_at, "2026-11-16T00:40:00.000Z");
    let work = seeded
        .version
        .blocks
        .iter()
        .find(|block| block.start_at == "2026-11-16T00:40:00.000Z")
        .unwrap();
    assert_eq!(
        conflict.task_ids.as_slice(),
        std::slice::from_ref(&work.task_id)
    );
    assert!(seeded.title(&work.task_id).is_some());
    let value = serde_json::to_value(conflict).unwrap();
    assert_eq!(
        keys(&value),
        [
            "block_count",
            "first_start_at",
            "goal_title",
            "plan_id",
            "plan_version",
            "scope",
            "task_ids",
            "task_title"
        ]
    );
    assert_eq!(list_block_conflicts(&store, None).unwrap(), conflicts);
    let refused = list_block_conflicts(&store, Some(&["오늘".into()])).unwrap_err();
    assert_eq!(
        issue(refused),
        (
            "/commitment_ids/0".to_owned(),
            "확인할 약속을 다시 골라 주세요.".to_owned()
        )
    );

    // The second goal's replan, twice: approved both times (the day's cap
    // is then reached).
    for _ in 0..2 {
        let proposal = ask(&store, &second.plan_id, None).unwrap();
        assert!(
            !proposal.candidate.flags.contains(&"infeasible"),
            "{proposal:?}"
        );
        approve(&store, &proposal).unwrap();
    }
    let held = ask(&store, &second.plan_id, None).unwrap_err();
    assert_eq!(held.code, "replan_suppressed");
    // The seeded goal's request resolves its own overlap: the cap does not
    // hold it back.
    let proposal = request(
        &store,
        json!({ "plan_id": seeded.plan_id(), "affected_task_ids": conflict.task_ids }),
    )
    .unwrap();
    approve(&store, &proposal).unwrap();
    assert!(list_block_conflicts(&store, None).unwrap().is_empty());
}
