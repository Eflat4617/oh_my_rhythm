//! The intake state machine, a port of
//! `packages/domain/src/intake/state-machine.ts` (SERVER-SPEC §7.9).
//!
//! A pure transition table: [`transition`] returns the next state and the
//! ordered effects the application must perform. It knows nothing about
//! storage or scheduling. `cancelled` and `failed` are terminal.

use std::fmt;

use crate::{DomainError, IntakeField};

/// Where an intake session is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntakeState {
    Created,
    TypeDetection,
    Clarification,
    NeedsInput,
    Decomposition,
    FeasibilityCheck,
    PlanProposals,
    AwaitingApproval,
    Scheduled,
    Cancelled,
    Failed,
}

impl IntakeState {
    /// Every state, in contract order.
    pub const ALL: [IntakeState; 11] = [
        IntakeState::Created,
        IntakeState::TypeDetection,
        IntakeState::Clarification,
        IntakeState::NeedsInput,
        IntakeState::Decomposition,
        IntakeState::FeasibilityCheck,
        IntakeState::PlanProposals,
        IntakeState::AwaitingApproval,
        IntakeState::Scheduled,
        IntakeState::Cancelled,
        IntakeState::Failed,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            IntakeState::Created => "created",
            IntakeState::TypeDetection => "type_detection",
            IntakeState::Clarification => "clarification",
            IntakeState::NeedsInput => "needs_input",
            IntakeState::Decomposition => "decomposition",
            IntakeState::FeasibilityCheck => "feasibility_check",
            IntakeState::PlanProposals => "plan_proposals",
            IntakeState::AwaitingApproval => "awaiting_approval",
            IntakeState::Scheduled => "scheduled",
            IntakeState::Cancelled => "cancelled",
            IntakeState::Failed => "failed",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == value)
    }

    /// `cancelled` and `failed` end a session.
    #[must_use]
    pub fn is_terminal(self) -> bool {
        matches!(self, IntakeState::Cancelled | IntakeState::Failed)
    }

    /// States in which the session's decomposition draft is shown with it
    /// (the reference's `DRAFT_STATES`).
    #[must_use]
    pub fn shows_draft(self) -> bool {
        matches!(
            self,
            IntakeState::Decomposition
                | IntakeState::FeasibilityCheck
                | IntakeState::PlanProposals
                | IntakeState::AwaitingApproval
                | IntakeState::Scheduled
        )
    }
}

impl fmt::Display for IntakeState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// How type detection classified an intake.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Classification {
    New,
    Similar,
}

impl Classification {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Classification::New => "new",
            Classification::Similar => "similar",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "new" => Some(Classification::New),
            "similar" => Some(Classification::Similar),
            _ => None,
        }
    }
}

/// Something that happened to a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntakeEvent {
    InputAccepted,
    TypeDetected {
        classification: Classification,
        missing_required: Vec<IntakeField>,
        /// The user's answer to "is it like this template?", when asked.
        similar_confirmed: Option<bool>,
    },
    UserRequestedMoreTime,
    UserAnswered,
    ProceedWithDefaults,
    DraftApproved,
    SchedulerCompleted {
        candidate_count: u32,
    },
    UserSelectedCandidate,
    ApprovalSucceeded,
    AvailabilityVersionMismatch,
    UserRequestedRescope,
    UserRequestedRegeneration,
    UserCancelled,
    UnrecoverableError,
}

impl IntakeEvent {
    /// The event's type name in the reference.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            IntakeEvent::InputAccepted => "input_accepted",
            IntakeEvent::TypeDetected { .. } => "type_detected",
            IntakeEvent::UserRequestedMoreTime => "user_requested_more_time",
            IntakeEvent::UserAnswered => "user_answered",
            IntakeEvent::ProceedWithDefaults => "proceed_with_defaults",
            IntakeEvent::DraftApproved => "draft_approved",
            IntakeEvent::SchedulerCompleted { .. } => "scheduler_completed",
            IntakeEvent::UserSelectedCandidate => "user_selected_candidate",
            IntakeEvent::ApprovalSucceeded => "approval_succeeded",
            IntakeEvent::AvailabilityVersionMismatch => "availability_version_mismatch",
            IntakeEvent::UserRequestedRescope => "user_requested_rescope",
            IntakeEvent::UserRequestedRegeneration => "user_requested_regeneration",
            IntakeEvent::UserCancelled => "user_cancelled",
            IntakeEvent::UnrecoverableError => "unrecoverable_error",
        }
    }
}

/// What the application must do after a transition, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntakeEffect {
    /// Run the type-detection agent.
    DetectType,
    GenerateQuestions,
    LoadTemplate,
    ApplyConservativeDefaults,
    /// Must be idempotent per (session, step key).
    CreateTasks,
    StorePlanCandidates,
    ScheduleBlocks,
    Notify,
    RegeneratePlan,
    EnterManualMode,
}

/// The result of a legal transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntakeTransition {
    pub state: IntakeState,
    pub effects: Vec<IntakeEffect>,
}

/// An action the session's state does not allow (409 `illegal_transition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IllegalIntakeTransition {
    pub from: IntakeState,
    /// The event or action name, as the reference names it in its message.
    pub event: &'static str,
}

impl fmt::Display for IllegalIntakeTransition {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "cannot apply {} while the intake session is {}",
            self.event, self.from
        )
    }
}

impl std::error::Error for IllegalIntakeTransition {}

impl From<IllegalIntakeTransition> for DomainError {
    fn from(error: IllegalIntakeTransition) -> Self {
        DomainError::IllegalTransition(error.to_string())
    }
}

/// True when `(state, event)` can be legal at all. Guard-dependent events
/// (`type_detected`) are checked by [`transition`] itself.
#[must_use]
pub fn can_transition(state: IntakeState, event: &IntakeEvent) -> bool {
    use IntakeEvent as E;
    use IntakeState as S;
    match event {
        E::UserCancelled | E::UnrecoverableError => !state.is_terminal(),
        E::InputAccepted => state == S::Created,
        E::TypeDetected { .. } => state == S::TypeDetection,
        E::UserRequestedMoreTime | E::ProceedWithDefaults => state == S::Clarification,
        E::UserAnswered => state == S::NeedsInput,
        E::DraftApproved => state == S::Decomposition,
        E::SchedulerCompleted { .. } => state == S::FeasibilityCheck,
        E::UserSelectedCandidate | E::UserRequestedRegeneration => state == S::PlanProposals,
        E::ApprovalSucceeded | E::AvailabilityVersionMismatch => state == S::AwaitingApproval,
        E::UserRequestedRescope => matches!(state, S::FeasibilityCheck | S::PlanProposals),
    }
}

/// The next state and the effects of `event` in `state`.
///
/// # Errors
///
/// [`IllegalIntakeTransition`] when the table has no such transition, or a
/// `type_detected` event classified as similar carries no confirmation.
pub fn transition(
    state: IntakeState,
    event: &IntakeEvent,
) -> Result<IntakeTransition, IllegalIntakeTransition> {
    use IntakeEffect as F;
    use IntakeEvent as E;
    use IntakeState as S;
    let illegal = IllegalIntakeTransition {
        from: state,
        event: event.name(),
    };
    if !can_transition(state, event) {
        return Err(illegal);
    }
    let (next, effects) = match event {
        E::InputAccepted => (S::TypeDetection, vec![F::DetectType]),
        E::TypeDetected {
            classification,
            missing_required,
            similar_confirmed,
        } => {
            if *classification == Classification::New || !missing_required.is_empty() {
                (S::Clarification, vec![F::GenerateQuestions])
            } else {
                match similar_confirmed {
                    Some(true) => (S::Decomposition, vec![F::LoadTemplate]),
                    // "Not similar" (05 §3): treat it as new and clarify.
                    Some(false) => (S::Clarification, vec![F::GenerateQuestions]),
                    None => return Err(illegal),
                }
            }
        }
        E::UserRequestedMoreTime => (S::NeedsInput, Vec::new()),
        E::UserAnswered => (S::Clarification, Vec::new()),
        E::ProceedWithDefaults => (S::Decomposition, vec![F::ApplyConservativeDefaults]),
        E::DraftApproved => (S::FeasibilityCheck, vec![F::CreateTasks]),
        // Zero feasible candidates still advances; proposals say why.
        E::SchedulerCompleted { .. } => (S::PlanProposals, vec![F::StorePlanCandidates]),
        E::UserSelectedCandidate => (S::AwaitingApproval, Vec::new()),
        E::ApprovalSucceeded => (S::Scheduled, vec![F::ScheduleBlocks, F::Notify]),
        E::AvailabilityVersionMismatch => (S::PlanProposals, vec![F::RegeneratePlan]),
        E::UserRequestedRescope => (S::Decomposition, Vec::new()),
        E::UserRequestedRegeneration => (S::FeasibilityCheck, Vec::new()),
        E::UserCancelled => (S::Cancelled, Vec::new()),
        E::UnrecoverableError => (S::Failed, vec![F::EnterManualMode]),
    };
    Ok(IntakeTransition {
        state: next,
        effects,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ProblemCode;

    fn similar_confirmed() -> IntakeEvent {
        IntakeEvent::TypeDetected {
            classification: Classification::Similar,
            missing_required: Vec::new(),
            similar_confirmed: Some(true),
        }
    }

    /// One event of each type, as the reference's table test uses them.
    fn representative_events() -> Vec<IntakeEvent> {
        vec![
            IntakeEvent::InputAccepted,
            similar_confirmed(),
            IntakeEvent::UserRequestedMoreTime,
            IntakeEvent::UserAnswered,
            IntakeEvent::ProceedWithDefaults,
            IntakeEvent::DraftApproved,
            IntakeEvent::SchedulerCompleted { candidate_count: 0 },
            IntakeEvent::UserSelectedCandidate,
            IntakeEvent::ApprovalSucceeded,
            IntakeEvent::AvailabilityVersionMismatch,
            IntakeEvent::UserRequestedRescope,
            IntakeEvent::UserRequestedRegeneration,
            IntakeEvent::UserCancelled,
            IntakeEvent::UnrecoverableError,
        ]
    }

    fn expected(state: IntakeState, event: &str) -> Option<IntakeState> {
        use IntakeState as S;
        let next = match (state, event) {
            (S::Created, "input_accepted") => S::TypeDetection,
            (S::TypeDetection, "type_detected") => S::Decomposition,
            (S::Clarification, "user_requested_more_time") => S::NeedsInput,
            (S::Clarification, "proceed_with_defaults") => S::Decomposition,
            (S::NeedsInput, "user_answered") => S::Clarification,
            (S::Decomposition, "draft_approved") => S::FeasibilityCheck,
            (S::FeasibilityCheck, "scheduler_completed") => S::PlanProposals,
            (S::FeasibilityCheck | S::PlanProposals, "user_requested_rescope") => S::Decomposition,
            (S::PlanProposals, "user_selected_candidate") => S::AwaitingApproval,
            (S::PlanProposals, "user_requested_regeneration") => S::FeasibilityCheck,
            (S::AwaitingApproval, "approval_succeeded") => S::Scheduled,
            (S::AwaitingApproval, "availability_version_mismatch") => S::PlanProposals,
            (S::Cancelled | S::Failed, _) => return None,
            (_, "user_cancelled") => S::Cancelled,
            (_, "unrecoverable_error") => S::Failed,
            _ => return None,
        };
        Some(next)
    }

    #[test]
    fn every_state_and_event_follows_the_transition_table() {
        let events = representative_events();
        assert_eq!(events.len(), 14);
        for state in IntakeState::ALL {
            for event in &events {
                let legal = expected(state, event.name());
                assert_eq!(
                    can_transition(state, event),
                    legal.is_some(),
                    "{state} --{}-->",
                    event.name()
                );
                match legal {
                    Some(next) => assert_eq!(transition(state, event).unwrap().state, next),
                    None => assert_eq!(
                        transition(state, event),
                        Err(IllegalIntakeTransition {
                            from: state,
                            event: event.name()
                        })
                    ),
                }
            }
        }
    }

    #[test]
    fn every_legal_transition_carries_the_documented_effects() {
        use IntakeEffect as F;
        use IntakeState as S;
        let effects = |state, event: IntakeEvent| transition(state, &event).unwrap().effects;
        assert_eq!(
            effects(S::Created, IntakeEvent::InputAccepted),
            [F::DetectType]
        );
        assert_eq!(
            effects(
                S::TypeDetection,
                IntakeEvent::TypeDetected {
                    classification: Classification::New,
                    missing_required: Vec::new(),
                    similar_confirmed: None,
                }
            ),
            [F::GenerateQuestions]
        );
        assert_eq!(
            effects(S::TypeDetection, similar_confirmed()),
            [F::LoadTemplate]
        );
        assert_eq!(
            effects(S::Clarification, IntakeEvent::ProceedWithDefaults),
            [F::ApplyConservativeDefaults]
        );
        assert_eq!(
            effects(S::Decomposition, IntakeEvent::DraftApproved),
            [F::CreateTasks]
        );
        assert_eq!(
            effects(
                S::FeasibilityCheck,
                IntakeEvent::SchedulerCompleted { candidate_count: 0 }
            ),
            [F::StorePlanCandidates]
        );
        assert_eq!(
            effects(S::AwaitingApproval, IntakeEvent::ApprovalSucceeded),
            [F::ScheduleBlocks, F::Notify]
        );
        assert_eq!(
            effects(
                S::AwaitingApproval,
                IntakeEvent::AvailabilityVersionMismatch
            ),
            [F::RegeneratePlan]
        );
        assert_eq!(
            effects(S::Clarification, IntakeEvent::UnrecoverableError),
            [F::EnterManualMode]
        );
    }

    #[test]
    fn type_detected_routes_new_or_incomplete_intakes_to_clarification() {
        let detected = |classification, missing_required, similar_confirmed| {
            transition(
                IntakeState::TypeDetection,
                &IntakeEvent::TypeDetected {
                    classification,
                    missing_required,
                    similar_confirmed,
                },
            )
        };
        assert_eq!(
            detected(Classification::New, Vec::new(), None)
                .unwrap()
                .state,
            IntakeState::Clarification
        );
        assert_eq!(
            detected(
                Classification::Similar,
                vec![IntakeField::DueAt],
                Some(true)
            )
            .unwrap()
            .state,
            IntakeState::Clarification
        );
        // A rejected similar type is treated as new.
        assert_eq!(
            detected(Classification::Similar, Vec::new(), Some(false))
                .unwrap()
                .state,
            IntakeState::Clarification
        );
    }

    #[test]
    fn a_similar_type_without_an_explicit_confirmation_is_refused_by_the_guard() {
        let error = transition(
            IntakeState::TypeDetection,
            &IntakeEvent::TypeDetected {
                classification: Classification::Similar,
                missing_required: Vec::new(),
                similar_confirmed: None,
            },
        )
        .unwrap_err();
        assert_eq!(error.event, "type_detected");
        let domain = DomainError::from(error);
        assert_eq!(domain.code(), ProblemCode::IllegalTransition);
        assert_eq!(
            domain.to_string(),
            "cannot apply type_detected while the intake session is type_detection"
        );
    }

    #[test]
    fn unknown_state_names_are_rejected_and_known_ones_round_trip() {
        for state in IntakeState::ALL {
            assert_eq!(IntakeState::parse(state.as_str()), Some(state));
        }
        assert_eq!(IntakeState::parse("bogus"), None);
        assert_eq!(IntakeState::parse("Clarification"), None);
        assert_eq!(
            Classification::parse("similar"),
            Some(Classification::Similar)
        );
        assert_eq!(Classification::parse("old"), None);
    }

    #[test]
    fn terminal_states_cannot_be_cancelled_again() {
        for terminal in [IntakeState::Cancelled, IntakeState::Failed] {
            assert!(terminal.is_terminal());
            assert!(transition(terminal, &IntakeEvent::UserCancelled).is_err());
        }
        assert_eq!(
            transition(IntakeState::Scheduled, &IntakeEvent::UserCancelled)
                .unwrap()
                .state,
            IntakeState::Cancelled
        );
        let draft_states: Vec<IntakeState> = IntakeState::ALL
            .into_iter()
            .filter(|state| state.shows_draft())
            .collect();
        assert_eq!(
            draft_states,
            [
                IntakeState::Decomposition,
                IntakeState::FeasibilityCheck,
                IntakeState::PlanProposals,
                IntakeState::AwaitingApproval,
                IntakeState::Scheduled
            ]
        );
    }
}
