//! Plans: schedule candidates for a scope of tasks, the versions an approval
//! fixes and their blocks (SERVER-SPEC §3.7, §5.13; reference:
//! `services/api/src/application/plan-service.ts` and the contract's `Plan`,
//! `PlanVersion` and `ScheduleBlock` schemas).
//!
//! The scheduler (`ohmydate-scheduler`) makes the candidates; these types are
//! what is kept of them. Explanation codes stay text here: the scheduler owns
//! the closed lists, and a stored item is shown as it was made.

use crate::{DomainError, Id, Instant, ValidationIssue, Version};

/// Longest horizon a plan may cover, in days.
pub const MAX_PLAN_HORIZON_DAYS: i64 = 366;
/// Most task ids a `{taskIds}` scope may name (the contract's `maxItems`).
pub const MAX_SCOPE_TASKS: usize = 100;

const MINUTE_MS: i64 = 60_000;
const DAY_MS: i64 = 24 * 60 * MINUTE_MS;

/// What a plan schedules: the tasks a goal's approved intakes made, or tasks
/// named one by one. Dependencies of those tasks join the plan as well.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PlanScope {
    Goal(Id),
    /// In the order of the request; a repeated id counts once.
    Tasks(Vec<Id>),
}

/// Lifecycle of a plan. An approval makes it `active`; nothing writes
/// `superseded` yet (the reference never does either).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlanStatus {
    Draft,
    Active,
    Superseded,
}

impl PlanStatus {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            PlanStatus::Draft => "draft",
            PlanStatus::Active => "active",
            PlanStatus::Superseded => "superseded",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "draft" => Some(PlanStatus::Draft),
            "active" => Some(PlanStatus::Active),
            "superseded" => Some(PlanStatus::Superseded),
            _ => None,
        }
    }
}

/// A published generator policy (blueprint 06 §4): one candidate each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlanPolicy {
    FrontLoaded,
    Balanced,
    FocusBlocked,
}

impl PlanPolicy {
    /// Every policy, in the order a plan without a choice asks for them.
    pub const ALL: [PlanPolicy; 3] = [
        PlanPolicy::FrontLoaded,
        PlanPolicy::Balanced,
        PlanPolicy::FocusBlocked,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            PlanPolicy::FrontLoaded => "front_loaded",
            PlanPolicy::Balanced => "balanced",
            PlanPolicy::FocusBlocked => "focus_blocked",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|policy| policy.as_str() == value)
    }
}

/// The time a plan covers, `[start, end)`, in whole minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PlanHorizon {
    pub start: Instant,
    pub end: Instant,
}

/// One work block of a candidate.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PlanBlock {
    pub task_id: Id,
    pub start_at: Instant,
    pub end_at: Instant,
}

/// The scheduler's measures of one candidate (SERVER-SPEC §5.3). Numbers are
/// kept as the scheduler gave them: `min_slack_min` is signed and may have a
/// fraction, and nothing is rounded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlanMetrics {
    pub total_focus_min: f64,
    pub min_slack_min: f64,
    pub max_daily_load_min: f64,
    pub avg_daily_load_min: f64,
    pub context_switches: f64,
    pub changed_blocks: f64,
    pub deficit_min: f64,
    pub capacity_deficit_min: f64,
    pub p90_coverage_ratio: f64,
}

/// A parameter of a coded explanation: a number or an opaque token (an id,
/// an instant, a date, a code).
#[derive(Debug, Clone, PartialEq)]
pub enum CodeParam {
    Number(f64),
    Text(String),
}

/// One explanation line or diversity-note sentence as a code and its
/// parameters (FU-62, FU-68), for the app to word in its own language.
#[derive(Debug, Clone, PartialEq)]
pub struct CodedItem {
    pub code: String,
    /// In the order the scheduler wrote them.
    pub params: Vec<(String, CodeParam)>,
}

/// A plan: what it schedules, over which horizon, in which time zone, for
/// which availability version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub id: Id,
    pub scope: PlanScope,
    pub status: PlanStatus,
    /// The approved version in force; `None` before the first approval.
    pub current_version_id: Option<Id>,
    /// The availability version the candidates were made for.
    pub availability_version: Version,
    pub horizon: PlanHorizon,
    /// The availability time zone the candidates were made in.
    pub time_zone: String,
    pub version: Version,
    pub created_at: Instant,
    pub updated_at: Instant,
    pub deleted_at: Option<Instant>,
}

/// One of a plan's schedule proposals: the scheduler's candidate for one
/// policy, as it was generated.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanCandidate {
    pub id: Id,
    pub plan_id: Id,
    /// Place among the plan's candidates: the order the policies were asked
    /// for, after the scheduler dropped look-alikes.
    pub position: u32,
    pub policy: PlanPolicy,
    /// Movable blocks only (locked and past blocks are not repeated), ordered
    /// by start, task id and end.
    pub blocks: Vec<PlanBlock>,
    /// `metrics.deficit_min` is the candidate's own shortfall,
    /// `metrics.capacity_deficit_min` the bound found before generation.
    pub metrics: PlanMetrics,
    /// True when the validator found nothing wrong.
    pub feasible: bool,
    /// English lines, for logs and old readers.
    pub explanation: Vec<String>,
    /// The coded form of `explanation`, item by item.
    pub explanation_items: Vec<CodedItem>,
    /// Only the first candidate of a plan carries the note.
    pub diversity_note: Option<String>,
    pub diversity_note_items: Vec<CodedItem>,
    pub generator_version: String,
    /// SHA-256 of the scheduling problem the candidate answers.
    pub input_hash: String,
    pub version: Version,
    pub created_at: Instant,
    pub updated_at: Instant,
}

/// Who made a plan version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlanVersionAuthor {
    /// An approval of a candidate.
    User,
    /// An approved replan proposal.
    Replan,
}

impl PlanVersionAuthor {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            PlanVersionAuthor::User => "user",
            PlanVersionAuthor::Replan => "replan",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "user" => Some(PlanVersionAuthor::User),
            "replan" => Some(PlanVersionAuthor::Replan),
            _ => None,
        }
    }
}

/// An approved state of a plan: the blocks in force from then on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanVersion {
    pub id: Id,
    pub plan_id: Id,
    /// 1 for the first approval of the plan, then one more each time.
    pub seq: u32,
    /// The approved candidate. It has no reference: a replaced candidate must
    /// not take approved history with it.
    pub candidate_id: Option<Id>,
    /// A replan's reason code.
    pub reason: Option<String>,
    pub created_by: PlanVersionAuthor,
    /// The availability version the approval was checked against.
    pub availability_version: Version,
    pub version: Version,
    pub created_at: Instant,
    pub updated_at: Instant,
}

/// What became of an approved block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlockStatus {
    Planned,
    Done,
    Skipped,
    Moved,
    /// Replaced by a later version; history, no longer in force.
    Superseded,
}

impl BlockStatus {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            BlockStatus::Planned => "planned",
            BlockStatus::Done => "done",
            BlockStatus::Skipped => "skipped",
            BlockStatus::Moved => "moved",
            BlockStatus::Superseded => "superseded",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "planned" => Some(BlockStatus::Planned),
            "done" => Some(BlockStatus::Done),
            "skipped" => Some(BlockStatus::Skipped),
            "moved" => Some(BlockStatus::Moved),
            "superseded" => Some(BlockStatus::Superseded),
            _ => None,
        }
    }
}

/// An approved block of work. Blocks that are not superseded never overlap
/// (the approving code checks it inside its write transaction).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleBlock {
    pub id: Id,
    pub plan_version_id: Id,
    pub task_id: Id,
    pub start_at: Instant,
    pub end_at: Instant,
    /// A locked block is never moved by a replan, a regeneration or a today
    /// action.
    pub locked: bool,
    pub status: BlockStatus,
    pub version: Version,
    pub created_at: Instant,
    pub updated_at: Instant,
}

impl ScheduleBlock {
    /// Whether the block is history at `now`: it started before `now`, or
    /// it was finished (`done`) whatever its start (DECISIONS D35). The
    /// reference counts only what started before now, so a block a focus
    /// finished ahead of its time came back as planned work after the next
    /// approval of its plan. History is never rewritten or superseded, and its
    /// minutes count as work already done on its task.
    #[must_use]
    pub fn is_history(&self, now: Instant) -> bool {
        self.status == BlockStatus::Done || self.start_at < now
    }

    /// A block finished ahead of its time: `done`, starting at or after
    /// `now`. It is history ([`Self::is_history`]) that still holds its
    /// time on the calendar.
    #[must_use]
    pub fn is_finished_ahead(&self, now: Instant) -> bool {
        self.status == BlockStatus::Done && self.start_at >= now
    }
}

/// A finding of the plan validator as the contract reports it (`Violation`):
/// the rule broken (`H1`–`H8`), the task it concerns, an English message
/// for logs, and the stable code with its parameters that an app words in its
/// own language (FU-62). Messages and parameters hold ids, instants, dates,
/// numbers and codes only, never user text.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanViolation {
    /// `H1` to `H8`.
    pub code: String,
    pub task_id: Option<Id>,
    pub message: String,
    /// `h1_tasks_overlap`, `h7_deficit`, …
    pub message_code: String,
    /// Ordered by name.
    pub params: Vec<(String, CodeParam)>,
}

impl PlanViolation {
    /// What an approval answers when a block it would write overlaps a block
    /// in force that the validator did not audit (SERVER-SPEC §5.14: the
    /// exclusion constraint's `h1_active_block_overlap`, without parameters).
    #[must_use]
    pub fn active_block_overlap() -> Self {
        Self {
            code: "H1".into(),
            task_id: None,
            message: "an approved block overlaps an active schedule block".into(),
            message_code: "h1_active_block_overlap".into(),
            params: Vec::new(),
        }
    }
}

/// The record of one approval (`schedule_approval`): which version it made,
/// under which key and availability version. An approval sent again with the
/// same key returns that version instead of making another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleApproval {
    pub id: Id,
    pub plan_version_id: Id,
    pub approved_at: Instant,
    pub idempotency_key: String,
    /// The availability version the approval was checked against.
    pub availability_version: Version,
    pub version: Version,
    pub created_at: Instant,
    pub updated_at: Instant,
}

/// Checks what the contract's `PlanCreate` schema says about a scope and the
/// policies, for callers that do not come through the HTTP validator: 1 to
/// 100 task ids, 1 to 3 policies without a repeat.
pub fn validate_plan_request(
    scope: &PlanScope,
    policies: Option<&[PlanPolicy]>,
) -> Result<(), DomainError> {
    let mut issues = Vec::new();
    if let PlanScope::Tasks(ids) = scope
        && (ids.is_empty() || ids.len() > MAX_SCOPE_TASKS)
    {
        issues.push(ValidationIssue::new(
            "/scope/taskIds",
            format!("taskIds must hold 1 to {MAX_SCOPE_TASKS} task ids"),
        ));
    }
    if let Some(policies) = policies {
        let repeated = policies
            .iter()
            .enumerate()
            .any(|(index, policy)| policies[..index].contains(policy));
        if policies.is_empty() || repeated {
            issues.push(ValidationIssue::new(
                "/policies",
                "policies must name 1 to 3 different policies",
            ));
        }
    }
    if issues.is_empty() {
        Ok(())
    } else {
        Err(DomainError::ValidationFailed(issues))
    }
}

fn minute_instant(path: &str, text: &str) -> Result<Instant, DomainError> {
    let at =
        Instant::parse_rfc3339(text).map_err(|_| DomainError::invalid(path, "invalid instant"))?;
    if at.epoch_ms() % MINUTE_MS != 0 {
        return Err(DomainError::invalid(
            path,
            "instant must have minute precision (microseconds are not supported)",
        ));
    }
    Ok(at)
}

/// Reads a plan horizon (`validateHorizon`): both ends are instants in whole
/// minutes (`/horizon/start`, `/horizon/end`), the end comes after the start
/// and at most 366 days later (`/horizon/end`). The first fault found is
/// reported, in that order.
pub fn parse_plan_horizon(start: &str, end: &str) -> Result<PlanHorizon, DomainError> {
    let start = minute_instant("/horizon/start", start)?;
    let end = minute_instant("/horizon/end", end)?;
    if end <= start {
        return Err(DomainError::invalid(
            "/horizon/end",
            "horizon end must be after horizon start",
        ));
    }
    if end.epoch_ms() - start.epoch_ms() > MAX_PLAN_HORIZON_DAYS * DAY_MS {
        return Err(DomainError::invalid(
            "/horizon/end",
            "horizon spans more than 366 days",
        ));
    }
    Ok(PlanHorizon { start, end })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(last: char) -> Id {
        Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c5{last}")).unwrap()
    }

    fn issue_paths(error: DomainError) -> Vec<String> {
        match error {
            DomainError::ValidationFailed(issues) => {
                issues.into_iter().map(|issue| issue.path).collect()
            }
            other => panic!("expected validation_failed, got {other:?}"),
        }
    }

    #[test]
    fn names_round_trip() {
        for status in [
            PlanStatus::Draft,
            PlanStatus::Active,
            PlanStatus::Superseded,
        ] {
            assert_eq!(PlanStatus::parse(status.as_str()), Some(status));
        }
        for policy in PlanPolicy::ALL {
            assert_eq!(PlanPolicy::parse(policy.as_str()), Some(policy));
        }
        for author in [PlanVersionAuthor::User, PlanVersionAuthor::Replan] {
            assert_eq!(PlanVersionAuthor::parse(author.as_str()), Some(author));
        }
        for status in [
            BlockStatus::Planned,
            BlockStatus::Done,
            BlockStatus::Skipped,
            BlockStatus::Moved,
            BlockStatus::Superseded,
        ] {
            assert_eq!(BlockStatus::parse(status.as_str()), Some(status));
        }
        assert_eq!(PlanStatus::parse("Active"), None);
        assert_eq!(PlanPolicy::parse("greedy"), None);
        assert_eq!(PlanVersionAuthor::parse("agent"), None);
        assert_eq!(BlockStatus::parse("deleted"), None);
        assert_eq!(
            PlanPolicy::ALL.map(PlanPolicy::as_str),
            ["front_loaded", "balanced", "focus_blocked"]
        );
    }

    #[test]
    fn a_done_block_is_history_whatever_its_start() {
        let at = |epoch_ms: i64| Instant::from_epoch_ms(epoch_ms).unwrap();
        let block = |status: BlockStatus, start_ms: i64| ScheduleBlock {
            id: id('1'),
            plan_version_id: id('2'),
            task_id: id('3'),
            start_at: at(start_ms),
            end_at: at(start_ms + 60_000),
            locked: false,
            status,
            version: Version::INITIAL,
            created_at: at(0),
            updated_at: at(0),
        };
        let now = at(1_000_000);
        // Planned: history once it has started, not when it starts now.
        assert!(block(BlockStatus::Planned, 999_999).is_history(now));
        assert!(!block(BlockStatus::Planned, 1_000_000).is_history(now));
        assert!(!block(BlockStatus::Planned, 2_000_000).is_finished_ahead(now));
        // Done: history before, at and after its start (DECISIONS D35).
        for start_ms in [999_999, 1_000_000, 2_000_000] {
            assert!(
                block(BlockStatus::Done, start_ms).is_history(now),
                "{start_ms}"
            );
        }
        assert!(!block(BlockStatus::Done, 999_999).is_finished_ahead(now));
        assert!(block(BlockStatus::Done, 1_000_000).is_finished_ahead(now));
        assert!(block(BlockStatus::Done, 2_000_000).is_finished_ahead(now));
        // Other statuses keep the clock's rule.
        for status in [
            BlockStatus::Skipped,
            BlockStatus::Moved,
            BlockStatus::Superseded,
        ] {
            assert!(!block(status, 2_000_000).is_history(now), "{status:?}");
            assert!(block(status, 0).is_history(now), "{status:?}");
            assert!(
                !block(status, 2_000_000).is_finished_ahead(now),
                "{status:?}"
            );
        }
    }

    #[test]
    fn a_scope_names_one_to_a_hundred_tasks_and_policies_do_not_repeat() {
        let one = PlanScope::Tasks(vec![id('1')]);
        assert_eq!(validate_plan_request(&one, None), Ok(()));
        assert_eq!(
            validate_plan_request(&PlanScope::Goal(id('2')), Some(&PlanPolicy::ALL)),
            Ok(())
        );
        // A repeated task id is allowed: the plan counts it once.
        let repeated = PlanScope::Tasks(vec![id('1'), id('1')]);
        assert_eq!(validate_plan_request(&repeated, None), Ok(()));
        let hundred = PlanScope::Tasks(vec![id('1'); MAX_SCOPE_TASKS]);
        assert_eq!(validate_plan_request(&hundred, None), Ok(()));

        let too_many = PlanScope::Tasks(vec![id('1'); MAX_SCOPE_TASKS + 1]);
        assert_eq!(
            issue_paths(validate_plan_request(&too_many, None).unwrap_err()),
            ["/scope/taskIds"]
        );
        let none = PlanScope::Tasks(Vec::new());
        assert_eq!(
            issue_paths(
                validate_plan_request(&none, Some(&[PlanPolicy::Balanced, PlanPolicy::Balanced]))
                    .unwrap_err()
            ),
            ["/scope/taskIds", "/policies"]
        );
        assert_eq!(
            issue_paths(validate_plan_request(&one, Some(&[])).unwrap_err()),
            ["/policies"]
        );
    }

    #[test]
    fn a_horizon_is_whole_minutes_forward_and_at_most_366_days() {
        let horizon =
            parse_plan_horizon("2026-11-11T00:00:00Z", "2026-11-14T00:00:00.000Z").unwrap();
        assert_eq!(horizon.start.to_rfc3339(), "2026-11-11T00:00:00.000Z");
        assert_eq!(horizon.end.to_rfc3339(), "2026-11-14T00:00:00.000Z");
        assert!(parse_plan_horizon("2026-01-01T00:00:00Z", "2027-01-02T00:00:00Z").is_ok());

        let refused = |start: &str, end: &str| {
            let error = parse_plan_horizon(start, end).unwrap_err();
            assert_eq!(error.code(), crate::ProblemCode::ValidationFailed);
            issue_paths(error).remove(0)
        };
        assert_eq!(
            refused("2026-11-11T00:00:00.123Z", "2026-11-14T00:00:00Z"),
            "/horizon/start"
        );
        assert_eq!(
            refused("2026-11-11T00:00:00.123456Z", "2026-11-14T00:00:00Z"),
            "/horizon/start"
        );
        assert_eq!(
            refused("yesterday", "2026-11-14T00:00:00Z"),
            "/horizon/start"
        );
        assert_eq!(
            refused("2026-11-11T00:00:00Z", "2026-11-14T00:00:30Z"),
            "/horizon/end"
        );
        assert_eq!(
            refused("2026-11-11T00:00:00Z", "2026-11-11T00:00:00Z"),
            "/horizon/end"
        );
        assert_eq!(
            refused("2026-01-01T00:00:00Z", "2027-03-01T00:00:00Z"),
            "/horizon/end"
        );
        assert_eq!(
            refused("2026-01-01T00:00:00Z", "2027-01-02T00:01:00Z"),
            "/horizon/end"
        );
    }
}
