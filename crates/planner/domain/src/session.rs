//! Focus sessions: the time a user spends on one task, started, paused,
//! resumed and completed, and the review that follows (SERVER-SPEC §3.10,
//! §6.3; reference: `services/api/src/application/session-service.ts`).
//!
//! Clients may replay events recorded offline. Their clocks are not
//! trusted: every client time is clamped to a window around the server's
//! clock and to the session's own history, never refused, and the seconds a
//! session holds are counted here from those clamped times.

use std::fmt;

use crate::{DomainError, Id, Instant, Version, ensure_no_nul, utf16_len};

/// How far back a session may say it started (the reference's
/// `STARTED_AT_LOOKBACK_MS`).
pub const STARTED_AT_LOOKBACK_MS: i64 = 24 * 60 * 60_000;
/// How far ahead of the server's clock a client time may be
/// (`FORWARD_CLOCK_TOLERANCE_MS`).
pub const FORWARD_CLOCK_TOLERANCE_MS: i64 = 2 * 60_000;
/// Longest client id, in UTF-16 units.
pub const MAX_CLIENT_ID_LENGTH: usize = 200;
/// Longest review note, in UTF-16 units.
pub const MAX_REVIEW_NOTE_LENGTH: usize = 2000;
/// Most reason chips one review may carry.
pub const MAX_REASON_CHIPS: usize = 10;

/// Where a session stands. Only one session is active at a time; any
/// number may be paused. Nothing sets `Abandoned` yet (as in the reference).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionState {
    Active,
    Paused,
    Completed,
    Abandoned,
}

impl SessionState {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            SessionState::Active => "active",
            SessionState::Paused => "paused",
            SessionState::Completed => "completed",
            SessionState::Abandoned => "abandoned",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "active" => Some(SessionState::Active),
            "paused" => Some(SessionState::Paused),
            "completed" => Some(SessionState::Completed),
            "abandoned" => Some(SessionState::Abandoned),
            _ => None,
        }
    }
}

impl fmt::Display for SessionState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// An event that moves a session on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionAction {
    /// `active` → `paused`; the interval counts as focus.
    Pause,
    /// `paused` → `active`; the interval counts as paused.
    Resume,
    /// `active` or `paused` → `completed`; the interval counts as what
    /// the session was doing, and the session ends.
    Complete,
}

impl SessionAction {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            SessionAction::Pause => "pause",
            SessionAction::Resume => "resume",
            SessionAction::Complete => "complete",
        }
    }

    /// True when a session in `state` accepts this action.
    #[must_use]
    pub fn allowed_from(self, state: SessionState) -> bool {
        match self {
            SessionAction::Pause => state == SessionState::Active,
            SessionAction::Resume => state == SessionState::Paused,
            SessionAction::Complete => {
                matches!(state, SessionState::Active | SessionState::Paused)
            }
        }
    }

    /// The state the action leads to.
    #[must_use]
    pub fn next_state(self) -> SessionState {
        match self {
            SessionAction::Pause => SessionState::Paused,
            SessionAction::Resume => SessionState::Active,
            SessionAction::Complete => SessionState::Completed,
        }
    }
}

/// A focus session on one task (`WorkSession`). The times and seconds are
/// the server's, computed from clamped client times.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkSession {
    pub id: Id,
    pub task_id: Id,
    /// The approved block the session works through, if it was started
    /// from one. Completing the session marks the block `done`.
    pub block_id: Option<Id>,
    pub state: SessionState,
    pub started_at: Instant,
    /// Set exactly when the session is completed (or abandoned).
    pub ended_at: Option<Instant>,
    /// Whole seconds spent active.
    pub focused_sec: i64,
    /// Whole seconds spent paused.
    pub paused_sec: i64,
    /// Which device recorded the session, as it named itself (1–200 UTF-16
    /// units). Recorded only.
    pub client_id: String,
    pub version: Version,
    pub created_at: Instant,
    pub updated_at: Instant,
}

/// `Math.min(Math.max(value, low), high)`: `high` wins when the bounds
/// cross, where `i64::clamp` would panic.
fn clamp_ms(value: i64, low: i64, high: i64) -> i64 {
    value.max(low).min(high)
}

/// The start a session takes from its client's clock: `client_started_at`
/// clamped to `[now − 24 h, now + 2 min]`.
#[must_use]
pub fn clamp_session_start(client_started_at: Instant, now: Instant) -> Instant {
    let clamped = clamp_ms(
        client_started_at.epoch_ms(),
        now.epoch_ms() - STARTED_AT_LOOKBACK_MS,
        now.epoch_ms() + FORWARD_CLOCK_TOLERANCE_MS,
    );
    // Between a valid client time and `now` whenever the window reaches past
    // the calendar's ends, so the conversion only fails for impossible input.
    Instant::from_epoch_ms(clamped).unwrap_or(now)
}

impl WorkSession {
    /// Where the session's counted time ends: its start plus every second
    /// it has counted, focused or paused.
    #[must_use]
    pub fn cursor_ms(&self) -> i64 {
        self.started_at.epoch_ms() + (self.focused_sec + self.paused_sec) * 1000
    }

    /// The session after `action` happened at `client_at` by the client's
    /// clock, with the server's clock reading `now`: the next version,
    /// updated at `now`.
    ///
    /// The event's time is `client_at` clamped to
    /// `[started_at, now + 2 min]`, and never before the session's cursor
    /// ([`Self::cursor_ms`]), so replayed or reordered events never count
    /// time twice or backwards. The whole seconds from the cursor to the event
    /// count as focus when the session was active and as a pause when it was
    /// paused. Completing sets `ended_at` to the event's time.
    ///
    /// # Errors
    ///
    /// 409 `session_state_conflict` when the session's state does not accept
    /// the action.
    pub fn apply(
        &self,
        action: SessionAction,
        client_at: Instant,
        now: Instant,
    ) -> Result<WorkSession, DomainError> {
        if !action.allowed_from(self.state) {
            return Err(DomainError::SessionStateConflict(format!(
                "{} cannot {}",
                self.state,
                action.as_str()
            )));
        }
        let cursor = self.cursor_ms();
        let event = cursor.max(clamp_ms(
            client_at.epoch_ms(),
            self.started_at.epoch_ms(),
            now.epoch_ms() + FORWARD_CLOCK_TOLERANCE_MS,
        ));
        let delta_sec = (event - cursor).div_euclid(1000);
        let (mut focused_sec, mut paused_sec) = (self.focused_sec, self.paused_sec);
        match self.state {
            SessionState::Active => focused_sec += delta_sec,
            SessionState::Paused => paused_sec += delta_sec,
            // Refused above.
            SessionState::Completed | SessionState::Abandoned => {}
        }
        let ended_at = match action {
            SessionAction::Complete => Some(
                Instant::from_epoch_ms(event)
                    .ok_or_else(|| DomainError::invalid("/clientAt", "invalid instant"))?,
            ),
            SessionAction::Pause | SessionAction::Resume => None,
        };
        Ok(WorkSession {
            state: action.next_state(),
            ended_at,
            focused_sec,
            paused_sec,
            version: self.version.next(),
            updated_at: now,
            ..self.clone()
        })
    }
}

/// Checks a client id: 1 to [`MAX_CLIENT_ID_LENGTH`] UTF-16 units without
/// NUL (`/clientId`).
///
/// # Errors
///
/// `validation_failed` under `/clientId`.
pub fn validate_client_id(client_id: &str) -> Result<(), DomainError> {
    let length = utf16_len(client_id);
    if !(1..=MAX_CLIENT_ID_LENGTH).contains(&length) {
        return Err(DomainError::invalid(
            "/clientId",
            &format!("clientId must be 1 to {MAX_CLIENT_ID_LENGTH} characters"),
        ));
    }
    ensure_no_nul("/clientId", client_id)
}

/// How the work of a session went, by the user's own account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReviewOutcome {
    Done,
    Partial,
    Blocked,
}

impl ReviewOutcome {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            ReviewOutcome::Done => "done",
            ReviewOutcome::Partial => "partial",
            ReviewOutcome::Blocked => "blocked",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "done" => Some(ReviewOutcome::Done),
            "partial" => Some(ReviewOutcome::Partial),
            "blocked" => Some(ReviewOutcome::Blocked),
            _ => None,
        }
    }
}

/// One reason a review may give, a chip the user taps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ReasonChip {
    FocusLost,
    Interrupted,
    TaskLarger,
    TaskSmaller,
    BlockedDependency,
    LowEnergy,
    Other,
}

impl ReasonChip {
    /// Every chip, in contract order.
    pub const ALL: [ReasonChip; 7] = [
        ReasonChip::FocusLost,
        ReasonChip::Interrupted,
        ReasonChip::TaskLarger,
        ReasonChip::TaskSmaller,
        ReasonChip::BlockedDependency,
        ReasonChip::LowEnergy,
        ReasonChip::Other,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            ReasonChip::FocusLost => "focus_lost",
            ReasonChip::Interrupted => "interrupted",
            ReasonChip::TaskLarger => "task_larger",
            ReasonChip::TaskSmaller => "task_smaller",
            ReasonChip::BlockedDependency => "blocked_dependency",
            ReasonChip::LowEnergy => "low_energy",
            ReasonChip::Other => "other",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|chip| chip.as_str() == value)
    }
}

/// What a review says (`SessionReviewRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionReview {
    pub outcome: ReviewOutcome,
    /// At most [`MAX_REASON_CHIPS`], each once, in the user's order.
    pub reason_chips: Vec<ReasonChip>,
    /// Personal text, at most [`MAX_REVIEW_NOTE_LENGTH`] UTF-16 units: never
    /// logged, never repeated in an error.
    pub note: Option<String>,
}

/// Checks a review the way the contract's schema does, plus the fork's NUL
/// rule.
///
/// # Errors
///
/// `validation_failed` under `/reasonChips` for more than ten chips or a
/// repeated one, and under `/note` for a note that is too long or holds NUL.
pub fn validate_session_review(review: &SessionReview) -> Result<(), DomainError> {
    if review.reason_chips.len() > MAX_REASON_CHIPS {
        return Err(DomainError::invalid(
            "/reasonChips",
            &format!("at most {MAX_REASON_CHIPS} reason chips"),
        ));
    }
    for (index, chip) in review.reason_chips.iter().enumerate() {
        if review.reason_chips[..index].contains(chip) {
            return Err(DomainError::invalid(
                "/reasonChips",
                "reason chips must not repeat",
            ));
        }
    }
    if let Some(note) = &review.note {
        if utf16_len(note) > MAX_REVIEW_NOTE_LENGTH {
            return Err(DomainError::invalid(
                "/note",
                &format!("note must be at most {MAX_REVIEW_NOTE_LENGTH} characters"),
            ));
        }
        ensure_no_nul("/note", note)?;
    }
    Ok(())
}

/// The stored review of one completed session (`task_completion_review`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionReview {
    pub id: Id,
    pub session_id: Id,
    pub outcome: ReviewOutcome,
    pub reason_chips: Vec<ReasonChip>,
    pub note: Option<String>,
    pub version: Version,
    pub created_at: Instant,
    pub updated_at: Instant,
}

/// Whether a learning sample counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FeedbackQuality {
    Ok,
    /// Cannot be learned from (no estimate, no focus), or far from the
    /// owner's other samples (learning decides that).
    Outlier,
    /// Allowed by the schema, as in the reference, but never written: an
    /// exclusion is the sample's `excluded` flag.
    Excluded,
}

impl FeedbackQuality {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            FeedbackQuality::Ok => "ok",
            FeedbackQuality::Outlier => "outlier",
            FeedbackQuality::Excluded => "excluded",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "ok" => Some(FeedbackQuality::Ok),
            "outlier" => Some(FeedbackQuality::Outlier),
            "excluded" => Some(FeedbackQuality::Excluded),
            _ => None,
        }
    }
}

/// The quality a sample starts with (`estimateQuality`): `outlier` when the
/// estimate is unknown (P50 0) or nothing was focused, `ok` otherwise.
#[must_use]
pub fn estimate_quality(estimated_p50: i64, actual_focus_min: i64) -> FeedbackQuality {
    if estimated_p50 <= 0 || actual_focus_min <= 0 {
        FeedbackQuality::Outlier
    } else {
        FeedbackQuality::Ok
    }
}

/// One estimation learning sample (`estimation_feedback`): the task's
/// cold-start P50 against the focus of all its completed sessions. A review
/// writes it; the contract's `EstimationFeedback` is its task, the two
/// numbers and the quality.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EstimationFeedback {
    pub id: Id,
    pub task_id: Id,
    /// Minutes; 0 when the task never had an estimate.
    pub estimated_p50: i64,
    /// Whole minutes, rounded half up.
    pub actual_focus_min: i64,
    /// Set by learning (`ok` or `outlier`); an owner's exclusion is
    /// [`EstimationFeedback::excluded`], not a quality.
    pub quality: FeedbackQuality,
    /// The owner left the sample out of learning ("내 패턴").
    pub excluded: bool,
    pub version: Version,
    pub created_at: Instant,
    pub updated_at: Instant,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Instant {
        Instant::parse_rfc3339(text).unwrap()
    }

    fn id(last: char) -> Id {
        Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c5{last}")).unwrap()
    }

    fn session(state: SessionState, focused_sec: i64, paused_sec: i64) -> WorkSession {
        WorkSession {
            id: id('1'),
            task_id: id('2'),
            block_id: None,
            state,
            started_at: at("2026-11-12T08:00:00Z"),
            ended_at: None,
            focused_sec,
            paused_sec,
            client_id: "device-1".into(),
            version: Version::INITIAL,
            created_at: at("2026-11-12T08:00:00Z"),
            updated_at: at("2026-11-12T08:00:00Z"),
        }
    }

    #[test]
    fn names_round_trip_and_unknown_ones_are_refused() {
        for state in [
            SessionState::Active,
            SessionState::Paused,
            SessionState::Completed,
            SessionState::Abandoned,
        ] {
            assert_eq!(SessionState::parse(state.as_str()), Some(state));
        }
        for outcome in [
            ReviewOutcome::Done,
            ReviewOutcome::Partial,
            ReviewOutcome::Blocked,
        ] {
            assert_eq!(ReviewOutcome::parse(outcome.as_str()), Some(outcome));
        }
        for chip in ReasonChip::ALL {
            assert_eq!(ReasonChip::parse(chip.as_str()), Some(chip));
        }
        for quality in [
            FeedbackQuality::Ok,
            FeedbackQuality::Outlier,
            FeedbackQuality::Excluded,
        ] {
            assert_eq!(FeedbackQuality::parse(quality.as_str()), Some(quality));
        }
        assert_eq!(SessionState::parse("Active"), None);
        assert_eq!(ReviewOutcome::parse("failed"), None);
        assert_eq!(ReasonChip::parse("tired"), None);
        assert_eq!(FeedbackQuality::parse(""), None);
    }

    #[test]
    fn a_start_is_clamped_to_a_day_back_and_two_minutes_ahead() {
        let now = at("2026-11-12T08:00:00Z");
        for (client, expected) in [
            ("2026-11-12T07:00:00Z", "2026-11-12T07:00:00Z"),
            ("2026-11-12T08:01:59.999Z", "2026-11-12T08:01:59.999Z"),
            ("2026-11-11T08:00:00Z", "2026-11-11T08:00:00Z"),
            ("2026-11-11T07:59:59.999Z", "2026-11-11T08:00:00Z"),
            ("2020-01-01T00:00:00Z", "2026-11-11T08:00:00Z"),
            ("2026-11-12T08:02:00.001Z", "2026-11-12T08:02:00Z"),
            ("2027-01-01T00:00:00Z", "2026-11-12T08:02:00Z"),
        ] {
            assert_eq!(
                clamp_session_start(at(client), now),
                at(expected),
                "{client}"
            );
        }
        // At the ends of the calendar the window is cut, never invalid.
        assert_eq!(
            clamp_session_start(Instant::MIN, Instant::MIN),
            Instant::MIN
        );
        assert_eq!(
            clamp_session_start(Instant::MAX, Instant::MAX),
            Instant::MAX
        );
    }

    #[test]
    fn each_action_is_allowed_only_from_its_states() {
        use SessionAction::{Complete, Pause, Resume};
        use SessionState::{Abandoned, Active, Completed, Paused};
        let allowed = [
            (Pause, Active),
            (Resume, Paused),
            (Complete, Active),
            (Complete, Paused),
        ];
        let now = at("2026-11-12T09:00:00Z");
        for action in [Pause, Resume, Complete] {
            for state in [Active, Paused, Completed, Abandoned] {
                let result = session(state, 0, 0).apply(action, now, now);
                if allowed.contains(&(action, state)) {
                    assert_eq!(result.unwrap().state, action.next_state());
                } else {
                    assert_eq!(
                        result.unwrap_err(),
                        DomainError::SessionStateConflict(format!(
                            "{} cannot {}",
                            state.as_str(),
                            action.as_str()
                        ))
                    );
                }
            }
        }
    }

    #[test]
    fn active_time_counts_as_focus_and_paused_time_as_a_pause() {
        let now = at("2026-11-12T09:00:00Z");
        let active = session(SessionState::Active, 0, 0);
        let paused = active
            .apply(SessionAction::Pause, at("2026-11-12T08:10:00Z"), now)
            .unwrap();
        assert_eq!(
            (paused.state, paused.focused_sec, paused.paused_sec),
            (SessionState::Paused, 600, 0)
        );
        assert_eq!(paused.version, Version::INITIAL.next());
        assert_eq!(paused.updated_at, now);
        assert_eq!(paused.ended_at, None);
        let resumed = paused
            .apply(SessionAction::Resume, at("2026-11-12T08:15:00Z"), now)
            .unwrap();
        assert_eq!((resumed.focused_sec, resumed.paused_sec), (600, 300));
        let completed = resumed
            .apply(SessionAction::Complete, at("2026-11-12T08:25:00Z"), now)
            .unwrap();
        assert_eq!(
            (completed.state, completed.focused_sec, completed.paused_sec),
            (SessionState::Completed, 1200, 300)
        );
        assert_eq!(completed.ended_at, Some(at("2026-11-12T08:25:00Z")));
        assert_eq!(completed.version.get(), 4);
        // Completing a paused session counts the pause.
        let from_pause = paused
            .apply(SessionAction::Complete, at("2026-11-12T08:12:00Z"), now)
            .unwrap();
        assert_eq!((from_pause.focused_sec, from_pause.paused_sec), (600, 120));
        assert_eq!(from_pause.ended_at, Some(at("2026-11-12T08:12:00Z")));
    }

    #[test]
    fn client_times_are_clamped_never_refused() {
        let now = at("2026-11-12T08:30:00Z");
        let active = session(SessionState::Active, 0, 0);
        // Before the start: nothing counts.
        let early = active
            .apply(SessionAction::Pause, at("2026-11-11T23:00:00Z"), now)
            .unwrap();
        assert_eq!(early.focused_sec, 0);
        // Past the server's clock: up to two minutes ahead counts.
        let late = active
            .apply(SessionAction::Pause, at("2026-11-13T00:00:00Z"), now)
            .unwrap();
        assert_eq!(late.focused_sec, 32 * 60);
        let completed = active
            .apply(SessionAction::Complete, at("2027-01-01T00:00:00Z"), now)
            .unwrap();
        assert_eq!(completed.ended_at, Some(at("2026-11-12T08:32:00Z")));
        // Before the cursor (an event replayed out of order): no time runs
        // backwards.
        let counted = session(SessionState::Paused, 600, 0);
        let replayed = counted
            .apply(SessionAction::Resume, at("2026-11-12T08:05:00Z"), now)
            .unwrap();
        assert_eq!((replayed.focused_sec, replayed.paused_sec), (600, 0));
        let ended = counted
            .apply(SessionAction::Complete, at("2026-11-12T08:05:00Z"), now)
            .unwrap();
        assert_eq!(ended.ended_at, Some(at("2026-11-12T08:10:00Z")));
    }

    #[test]
    fn intervals_count_whole_seconds_from_the_cursor() {
        let now = at("2026-11-12T09:00:00Z");
        let active = session(SessionState::Active, 0, 0);
        let paused = active
            .apply(SessionAction::Pause, at("2026-11-12T08:00:01.999Z"), now)
            .unwrap();
        assert_eq!(paused.focused_sec, 1);
        assert_eq!(paused.cursor_ms(), at("2026-11-12T08:00:01Z").epoch_ms());
        // The leftover fraction is not lost: the next interval starts at the
        // cursor, not at the event, and counts it.
        let resumed = paused
            .apply(SessionAction::Resume, at("2026-11-12T08:00:02.500Z"), now)
            .unwrap();
        assert_eq!(resumed.paused_sec, 1);
        let ended = resumed
            .apply(SessionAction::Complete, at("2026-11-12T08:00:02.999Z"), now)
            .unwrap();
        assert_eq!((ended.focused_sec, ended.paused_sec), (1, 1));
        // The end is the event's own time, not the cursor.
        assert_eq!(ended.ended_at, Some(at("2026-11-12T08:00:02.999Z")));
    }

    // The trail oh_my_date's `SessionService` gave for the same events (run
    // with Node over an in-memory store): pause at 08:10, a resume replayed
    // from 08:05, and a completion from a clock far ahead.
    #[test]
    fn a_replayed_trail_counts_what_the_reference_counts() {
        let now = at("2026-11-12T08:30:00Z");
        let mut current = session(SessionState::Active, 0, 0);
        let mut trail = Vec::new();
        for (action, client_at) in [
            (SessionAction::Pause, "2026-11-12T08:10:00Z"),
            (SessionAction::Resume, "2026-11-12T08:05:00Z"),
            (SessionAction::Complete, "2027-01-01T00:00:00Z"),
        ] {
            current = current.apply(action, at(client_at), now).unwrap();
            trail.push((current.state, current.focused_sec, current.paused_sec));
        }
        assert_eq!(
            trail,
            [
                (SessionState::Paused, 600, 0),
                (SessionState::Active, 600, 0),
                (SessionState::Completed, 1920, 0),
            ]
        );
        assert_eq!(current.ended_at, Some(at("2026-11-12T08:32:00Z")));
    }

    #[test]
    fn client_ids_need_one_to_two_hundred_units_without_nul() {
        assert!(validate_client_id("desktop").is_ok());
        assert!(validate_client_id(&"가".repeat(200)).is_ok());
        for refused in [
            String::new(),
            "a".repeat(201),
            "😀".repeat(101),
            "desk\0top".into(),
        ] {
            let error = validate_client_id(&refused).unwrap_err();
            let DomainError::ValidationFailed(issues) = error else {
                panic!("{refused:?}");
            };
            assert_eq!(issues[0].path, "/clientId", "{refused:?}");
        }
    }

    fn review(reason_chips: Vec<ReasonChip>, note: Option<&str>) -> SessionReview {
        SessionReview {
            outcome: ReviewOutcome::Partial,
            reason_chips,
            note: note.map(str::to_owned),
        }
    }

    fn refused_path(review: &SessionReview) -> String {
        match validate_session_review(review).unwrap_err() {
            DomainError::ValidationFailed(issues) => issues[0].path.clone(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_review_takes_distinct_chips_and_a_bounded_note() {
        assert!(validate_session_review(&review(ReasonChip::ALL.to_vec(), None)).is_ok());
        assert!(validate_session_review(&review(Vec::new(), Some(&"메".repeat(2000)))).is_ok());
        assert!(validate_session_review(&review(Vec::new(), Some(""))).is_ok());
        let repeated = review(
            vec![ReasonChip::Other, ReasonChip::FocusLost, ReasonChip::Other],
            None,
        );
        assert_eq!(refused_path(&repeated), "/reasonChips");
        let eleven = review(
            ReasonChip::ALL
                .iter()
                .chain(&ReasonChip::ALL[..4])
                .copied()
                .collect(),
            None,
        );
        assert_eq!(refused_path(&eleven), "/reasonChips");
        let note = "private note that must never be repeated";
        for long in [note.repeat(60), format!("{note}\0")] {
            let refused = review(Vec::new(), Some(&long));
            assert_eq!(refused_path(&refused), "/note");
            let message = validate_session_review(&refused).unwrap_err().to_string();
            assert!(!message.contains(note), "{message}");
        }
    }

    #[test]
    fn a_sample_without_an_estimate_or_focus_starts_as_an_outlier() {
        assert_eq!(estimate_quality(60, 50), FeedbackQuality::Ok);
        assert_eq!(estimate_quality(0, 50), FeedbackQuality::Outlier);
        assert_eq!(estimate_quality(60, 0), FeedbackQuality::Outlier);
        assert_eq!(estimate_quality(0, 0), FeedbackQuality::Outlier);
        assert_eq!(estimate_quality(1, 1), FeedbackQuality::Ok);
    }
}
