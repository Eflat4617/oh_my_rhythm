//! Interview questions, a port of `packages/domain/src/intake/questions.ts`
//! (SERVER-SPEC §7.9).
//!
//! Pure and deterministic: fields already known from the input or earlier
//! answers are never asked, a round asks at most five questions and the
//! interview has at most two rounds, required fields first. `skip`, `idk`
//! and questions left unanswered become explicit, conservative assumptions.
//!
//! The reference writes its prompts and defaults in English only. Rhythm
//! shows Korean (DECISIONS D14), so the text follows the owner's
//! [`OutputLanguage`] as the manual draft does; the English text is the
//! reference's.

use crate::{AnswerAction, DomainError, IntakeField, IntakeValue, OutputLanguage};

pub const MAX_QUESTIONS_PER_ROUND: usize = 5;
pub const MAX_QUESTION_ROUNDS: u32 = 2;

impl IntakeField {
    /// The question that asks for this field.
    #[must_use]
    pub fn prompt(self, language: OutputLanguage) -> &'static str {
        match language {
            OutputLanguage::Korean => match self {
                IntakeField::Deliverable => "결과물로 무엇을 내야 하나요?",
                IntakeField::DueAt => "마감은 언제인가요?",
                IntakeField::EstimatedScope => {
                    "일의 크기는 어느 정도인가요? 작음, 보통, 큼 중에서 골라 주세요."
                }
                IntakeField::CurrentProgress => "지금까지 얼마나 해 두었나요?",
                IntakeField::AvailabilityConfirmed => "이 일에 쓸 시간을 이미 정해 두었나요?",
                IntakeField::Prerequisites => "시작하기 전에 먼저 필요한 것이 있나요?",
                IntakeField::Priority => "다른 일과 비교해 얼마나 중요한가요?",
                IntakeField::MaxFocusMinutes => "한 번에 최대 몇 분까지 집중할 수 있나요?",
                IntakeField::ReviewNeeded => "마감 전에 검토하거나 여유를 둘 단계가 필요한가요?",
            },
            OutputLanguage::English => match self {
                IntakeField::Deliverable => "What exactly should be produced as the deliverable?",
                IntakeField::DueAt => "When is it due?",
                IntakeField::EstimatedScope => "How large does this feel: small, medium, or large?",
                IntakeField::CurrentProgress => "How much have you already completed?",
                IntakeField::AvailabilityConfirmed => {
                    "Are the available work hours for this already confirmed?"
                }
                IntakeField::Prerequisites => "Is anything required before you can start?",
                IntakeField::Priority => "How important is this compared with your other work?",
                IntakeField::MaxFocusMinutes => {
                    "What is the longest single focus session you can sustain? (minutes)"
                }
                IntakeField::ReviewNeeded => {
                    "Do you need a review or buffer step before the deadline?"
                }
            },
        }
    }

    /// The conservative value assumed when the field stays unanswered. Each
    /// leans toward a less optimistic schedule.
    #[must_use]
    pub fn conservative_default(self, language: OutputLanguage) -> &'static str {
        match language {
            OutputLanguage::Korean => match self {
                IntakeField::Deliverable => "결과물 미정(계획 전에 확인)",
                IntakeField::DueAt => "마감 없음",
                IntakeField::EstimatedScope => "넉넉한 추정(P90) 사용",
                IntakeField::CurrentProgress => "0%",
                IntakeField::AvailabilityConfirmed => "확인 안 됨(승인 전에 직접 확인)",
                IntakeField::Prerequisites => "없음",
                IntakeField::Priority => "3",
                IntakeField::MaxFocusMinutes => "60분",
                IntakeField::ReviewNeeded => "필요함",
            },
            OutputLanguage::English => match self {
                IntakeField::Deliverable => "unspecified deliverable (confirm before scheduling)",
                IntakeField::DueAt => "no deadline assumed",
                IntakeField::EstimatedScope => "use the P90 estimate",
                IntakeField::CurrentProgress => "0%",
                IntakeField::AvailabilityConfirmed => {
                    "not confirmed (manual check before approval)"
                }
                IntakeField::Prerequisites => "none assumed",
                IntakeField::Priority => "3",
                IntakeField::MaxFocusMinutes => "60",
                IntakeField::ReviewNeeded => "true",
            },
        }
    }

    /// A short name for the field in assumption lines of a draft.
    #[must_use]
    pub fn label(self, language: OutputLanguage) -> &'static str {
        match language {
            OutputLanguage::Korean => match self {
                IntakeField::Deliverable => "결과물",
                IntakeField::DueAt => "마감",
                IntakeField::EstimatedScope => "일의 크기",
                IntakeField::CurrentProgress => "진행 정도",
                IntakeField::AvailabilityConfirmed => "쓸 시간 확인",
                IntakeField::Prerequisites => "먼저 필요한 것",
                IntakeField::Priority => "우선순위",
                IntakeField::MaxFocusMinutes => "최대 집중 시간",
                IntakeField::ReviewNeeded => "검토 단계",
            },
            OutputLanguage::English => self.as_str(),
        }
    }
}

/// One answer the planner takes into account.
#[derive(Debug, Clone, PartialEq)]
pub struct IntakeAnswer {
    pub field: IntakeField,
    pub action: AnswerAction,
    /// Only an `answer` carries a value.
    pub value: Option<IntakeValue>,
}

/// A question to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlannedQuestion {
    pub field: IntakeField,
    pub prompt: &'static str,
    pub required: bool,
}

impl PlannedQuestion {
    /// What the user can do with any question.
    pub const CHOICES: [AnswerAction; 3] =
        [AnswerAction::Answer, AnswerAction::Skip, AnswerAction::Idk];
}

/// Why a field is assumed rather than answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AssumptionReason {
    Skip,
    Idk,
    /// Asked in an earlier round and never answered.
    Unanswered,
}

impl AssumptionReason {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            AssumptionReason::Skip => "skip",
            AssumptionReason::Idk => "idk",
            AssumptionReason::Unanswered => "unanswered",
        }
    }

    fn of(action: AnswerAction) -> Self {
        match action {
            AnswerAction::Idk => AssumptionReason::Idk,
            AnswerAction::Skip | AnswerAction::Answer => AssumptionReason::Skip,
        }
    }
}

/// A fact the plan assumes and shows to the user, never silently invents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntakeAssumption {
    pub field: IntakeField,
    pub reason: AssumptionReason,
    pub value: &'static str,
}

impl IntakeAssumption {
    /// The line a draft lists for it: the reference's `field=value` in
    /// English, `이름: 값` in Korean.
    #[must_use]
    pub fn draft_line(&self, language: OutputLanguage) -> String {
        match language {
            OutputLanguage::Korean => format!("{}: {}", self.field.label(language), self.value),
            OutputLanguage::English => format!("{}={}", self.field.as_str(), self.value),
        }
    }
}

/// The next round of the interview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionPlan {
    pub round: u32,
    pub questions: Vec<PlannedQuestion>,
    pub assumptions: Vec<IntakeAssumption>,
    /// No field is left to resolve.
    pub complete: bool,
    /// The round limit was reached with fields still unresolved.
    pub exhausted: bool,
    /// Fields still unresolved once this round's questions are taken out.
    pub remaining_fields: Vec<IntakeField>,
}

/// What the planner knows.
#[derive(Debug, Clone, Copy)]
pub struct QuestionPlanInput<'a> {
    pub required_fields: &'a [IntakeField],
    pub optional_fields: &'a [IntakeField],
    /// Fields the input already answers ([`crate::IntakeInput::known_fields`]).
    pub known: &'a [IntakeField],
    /// Answers of earlier rounds, oldest first.
    pub previous_answers: &'a [IntakeAnswer],
    /// Fields asked in earlier rounds.
    pub asked_fields: &'a [IntakeField],
    /// 1-based.
    pub round: u32,
    /// Capped at [`MAX_QUESTIONS_PER_ROUND`].
    pub max_per_round: usize,
    pub language: OutputLanguage,
}

impl Default for QuestionPlanInput<'_> {
    fn default() -> Self {
        Self {
            required_fields: &IntakeField::REQUIRED,
            optional_fields: &IntakeField::OPTIONAL,
            known: &[],
            previous_answers: &[],
            asked_fields: &[],
            round: 1,
            max_per_round: MAX_QUESTIONS_PER_ROUND,
            language: OutputLanguage::Korean,
        }
    }
}

/// `skip` and `idk` answers as assumptions, the first per field.
#[must_use]
pub fn conservative_assumptions(
    answers: &[IntakeAnswer],
    language: OutputLanguage,
) -> Vec<IntakeAssumption> {
    let mut seen: Vec<IntakeField> = Vec::new();
    let mut assumptions = Vec::new();
    for answer in answers {
        if answer.action == AnswerAction::Answer || seen.contains(&answer.field) {
            continue;
        }
        seen.push(answer.field);
        assumptions.push(IntakeAssumption {
            field: answer.field,
            reason: AssumptionReason::of(answer.action),
            value: answer.field.conservative_default(language),
        });
    }
    assumptions
}

/// Plans the next round of questions.
///
/// A field is never asked when it is known or was asked before. Fields asked
/// but not answered stay unresolved and are assumed (`unanswered`); `skip`
/// and `idk` are assumed with their reason; a later real answer replaces an
/// earlier assumption. The result depends only on the input.
///
/// # Errors
///
/// `validation_failed` (`round`) for round 0.
pub fn plan_questions(input: &QuestionPlanInput<'_>) -> Result<QuestionPlan, DomainError> {
    if input.round < 1 {
        return Err(DomainError::invalid(
            "round",
            "round must be a positive integer",
        ));
    }
    let language = input.language;

    // The latest answer per field, in the order fields were first answered.
    let mut latest: Vec<&IntakeAnswer> = Vec::new();
    for answer in input.previous_answers {
        match latest.iter_mut().find(|entry| entry.field == answer.field) {
            Some(entry) => *entry = answer,
            None => latest.push(answer),
        }
    }
    let answered = |field: IntakeField| latest.iter().any(|answer| answer.field == field);
    let resolved_by_answer = |field: IntakeField| {
        latest.iter().any(|answer| {
            answer.field == field
                && answer.action == AnswerAction::Answer
                && answer.value.as_ref().is_some_and(IntakeValue::is_provided)
        })
    };
    let assumed = |field: IntakeField| {
        latest
            .iter()
            .any(|answer| answer.field == field && answer.action != AnswerAction::Answer)
    };
    let known = |field: IntakeField| input.known.contains(&field);
    let asked = |field: IntakeField| input.asked_fields.contains(&field);

    let mut ordered: Vec<(IntakeField, bool)> = Vec::new();
    for (fields, required) in [
        (input.required_fields, true),
        (input.optional_fields, false),
    ] {
        for field in fields {
            if !ordered.iter().any(|(seen, _)| seen == field) {
                ordered.push((*field, required));
            }
        }
    }
    let pending: Vec<(IntakeField, bool)> = ordered
        .into_iter()
        .filter(|(field, _)| !known(*field) && !resolved_by_answer(*field) && !assumed(*field))
        .collect();
    let asked_pending: Vec<IntakeField> = pending
        .iter()
        .filter(|(field, _)| asked(*field) || answered(*field))
        .map(|(field, _)| *field)
        .collect();
    let askable: Vec<(IntakeField, bool)> = pending
        .iter()
        .filter(|(field, _)| !asked(*field) && !answered(*field))
        .copied()
        .collect();

    let mut assumptions: Vec<IntakeAssumption> = Vec::new();
    for answer in &latest {
        if answer.action == AnswerAction::Answer
            || known(answer.field)
            || resolved_by_answer(answer.field)
        {
            continue;
        }
        assumptions.push(IntakeAssumption {
            field: answer.field,
            reason: AssumptionReason::of(answer.action),
            value: answer.field.conservative_default(language),
        });
    }
    for field in asked_pending {
        if assumptions
            .iter()
            .any(|assumption| assumption.field == field)
        {
            continue;
        }
        assumptions.push(IntakeAssumption {
            field,
            reason: AssumptionReason::Unanswered,
            value: field.conservative_default(language),
        });
    }

    let pending_fields: Vec<IntakeField> = pending.iter().map(|(field, _)| *field).collect();
    if input.round > MAX_QUESTION_ROUNDS {
        return Ok(QuestionPlan {
            round: input.round,
            questions: Vec::new(),
            assumptions,
            complete: pending_fields.is_empty(),
            exhausted: !pending_fields.is_empty(),
            remaining_fields: pending_fields,
        });
    }

    let per_round = input.max_per_round.min(MAX_QUESTIONS_PER_ROUND);
    let selected: Vec<(IntakeField, bool)> = askable.into_iter().take(per_round).collect();
    let questions: Vec<PlannedQuestion> = selected
        .iter()
        .map(|(field, required)| PlannedQuestion {
            field: *field,
            prompt: field.prompt(language),
            required: *required,
        })
        .collect();
    let remaining_fields: Vec<IntakeField> = pending_fields
        .iter()
        .filter(|field| !selected.iter().any(|(chosen, _)| chosen == *field))
        .copied()
        .collect();
    let last_round = input.round >= MAX_QUESTION_ROUNDS;
    Ok(QuestionPlan {
        round: input.round,
        questions,
        assumptions,
        complete: pending_fields.is_empty(),
        exhausted: last_round && !remaining_fields.is_empty(),
        remaining_fields,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::IntakeInput;

    const ALL: [IntakeField; 9] = IntakeField::ALL;
    const EN: OutputLanguage = OutputLanguage::English;

    fn answer(
        field: IntakeField,
        action: AnswerAction,
        value: Option<IntakeValue>,
    ) -> IntakeAnswer {
        IntakeAnswer {
            field,
            action,
            value,
        }
    }

    fn text(value: &str) -> Option<IntakeValue> {
        Some(IntakeValue::Text(value.to_owned()))
    }

    fn fields(questions: &[PlannedQuestion]) -> Vec<IntakeField> {
        questions.iter().map(|question| question.field).collect()
    }

    fn plan(input: QuestionPlanInput<'_>) -> QuestionPlan {
        plan_questions(&input).unwrap()
    }

    #[test]
    fn no_questions_when_every_field_is_known() {
        let plan = plan(QuestionPlanInput {
            known: &ALL,
            ..QuestionPlanInput::default()
        });
        assert!(plan.questions.is_empty());
        assert!(plan.complete);
        assert!(plan.remaining_fields.is_empty());
    }

    #[test]
    fn required_fields_come_first_and_duplicates_are_asked_once() {
        let plan = plan(QuestionPlanInput {
            required_fields: &[
                IntakeField::DueAt,
                IntakeField::Deliverable,
                IntakeField::DueAt,
            ],
            optional_fields: &[IntakeField::Priority, IntakeField::Deliverable],
            ..QuestionPlanInput::default()
        });
        assert_eq!(
            fields(&plan.questions),
            [
                IntakeField::DueAt,
                IntakeField::Deliverable,
                IntakeField::Priority
            ]
        );
        assert!(plan.questions[0].required);
        assert!(!plan.questions[2].required);
    }

    #[test]
    fn every_question_offers_skip_and_idk_and_has_a_prompt() {
        let plan = plan(QuestionPlanInput::default());
        assert!(!plan.questions.is_empty());
        assert_eq!(
            PlannedQuestion::CHOICES,
            [AnswerAction::Answer, AnswerAction::Skip, AnswerAction::Idk]
        );
        for question in &plan.questions {
            assert_eq!(
                question.prompt,
                question.field.prompt(OutputLanguage::Korean)
            );
        }
    }

    #[test]
    fn a_round_asks_at_most_five_questions() {
        let plan = plan(QuestionPlanInput {
            required_fields: &ALL,
            optional_fields: &[],
            ..QuestionPlanInput::default()
        });
        assert_eq!(plan.questions.len(), MAX_QUESTIONS_PER_ROUND);
        assert_eq!(
            plan.remaining_fields.len(),
            ALL.len() - MAX_QUESTIONS_PER_ROUND
        );
        assert!(!plan.exhausted);
        let capped = plan_questions(&QuestionPlanInput {
            max_per_round: 50,
            ..QuestionPlanInput::default()
        })
        .unwrap();
        assert_eq!(capped.questions.len(), MAX_QUESTIONS_PER_ROUND);
    }

    #[test]
    fn the_interview_stops_after_two_rounds_and_says_so() {
        let first = plan(QuestionPlanInput {
            required_fields: &ALL,
            optional_fields: &[],
            max_per_round: 2,
            ..QuestionPlanInput::default()
        });
        let asked_first = fields(&first.questions);
        let second = plan(QuestionPlanInput {
            required_fields: &ALL,
            optional_fields: &[],
            round: 2,
            max_per_round: 2,
            asked_fields: &asked_first,
            ..QuestionPlanInput::default()
        });
        assert_eq!(first.questions.len(), 2);
        assert_eq!(second.questions.len(), 2);
        assert!(second.exhausted);
        assert_eq!(second.remaining_fields.len(), ALL.len() - 2);

        let asked_both: Vec<IntakeField> = asked_first
            .iter()
            .chain(&fields(&second.questions))
            .copied()
            .collect();
        let third = plan(QuestionPlanInput {
            required_fields: &ALL,
            optional_fields: &[],
            round: 3,
            max_per_round: 2,
            asked_fields: &asked_both,
            ..QuestionPlanInput::default()
        });
        assert!(third.questions.is_empty());
        assert!(third.exhausted);
        assert!(!third.complete);
    }

    #[test]
    fn fields_asked_in_an_earlier_round_are_not_asked_again() {
        let plan = plan(QuestionPlanInput {
            asked_fields: &[IntakeField::Deliverable, IntakeField::DueAt],
            ..QuestionPlanInput::default()
        });
        let asked = fields(&plan.questions);
        assert!(!asked.contains(&IntakeField::Deliverable));
        assert!(!asked.contains(&IntakeField::DueAt));
    }

    #[test]
    fn skip_and_idk_become_conservative_assumptions_without_the_values() {
        let assumptions = conservative_assumptions(
            &[
                answer(IntakeField::CurrentProgress, AnswerAction::Idk, None),
                answer(IntakeField::MaxFocusMinutes, AnswerAction::Skip, None),
                answer(
                    IntakeField::Deliverable,
                    AnswerAction::Answer,
                    text("Essay"),
                ),
                answer(IntakeField::MaxFocusMinutes, AnswerAction::Idk, None),
            ],
            EN,
        );
        assert_eq!(
            assumptions,
            [
                IntakeAssumption {
                    field: IntakeField::CurrentProgress,
                    reason: AssumptionReason::Idk,
                    value: "0%"
                },
                IntakeAssumption {
                    field: IntakeField::MaxFocusMinutes,
                    reason: AssumptionReason::Skip,
                    value: "60"
                },
            ]
        );
    }

    #[test]
    fn earlier_answers_take_fields_out_of_later_rounds() {
        let answers = [
            answer(
                IntakeField::Deliverable,
                AnswerAction::Answer,
                text("Slides"),
            ),
            answer(IntakeField::DueAt, AnswerAction::Skip, None),
        ];
        let plan = plan(QuestionPlanInput {
            previous_answers: &answers,
            language: EN,
            ..QuestionPlanInput::default()
        });
        let asked = fields(&plan.questions);
        assert!(!asked.contains(&IntakeField::Deliverable));
        assert!(!asked.contains(&IntakeField::DueAt));
        assert_eq!(
            plan.assumptions,
            [IntakeAssumption {
                field: IntakeField::DueAt,
                reason: AssumptionReason::Skip,
                value: "no deadline assumed"
            }]
        );
    }

    #[test]
    fn blank_text_in_the_input_is_not_a_known_value() {
        let input = IntakeInput {
            deliverable: Some("   ".into()),
            ..IntakeInput::titled("보고서")
        };
        let known = input.known_fields();
        let plan = plan(QuestionPlanInput {
            known: &known,
            ..QuestionPlanInput::default()
        });
        assert!(fields(&plan.questions).contains(&IntakeField::Deliverable));
        assert!(fields(&plan.questions).contains(&IntakeField::DueAt));
    }

    #[test]
    fn planning_is_deterministic() {
        let input = QuestionPlanInput {
            known: &[IntakeField::DueAt],
            ..QuestionPlanInput::default()
        };
        assert_eq!(plan_questions(&input), plan_questions(&input));
    }

    #[test]
    fn asked_but_unanswered_fields_stay_open_and_are_assumed() {
        let plan = plan(QuestionPlanInput {
            round: 2,
            asked_fields: &ALL,
            ..QuestionPlanInput::default()
        });
        assert!(plan.questions.is_empty());
        assert!(!plan.complete);
        assert!(plan.exhausted);
        assert_eq!(plan.remaining_fields, ALL);
        assert_eq!(plan.assumptions.len(), ALL.len());
        assert!(
            plan.assumptions
                .iter()
                .all(|assumption| assumption.reason == AssumptionReason::Unanswered)
        );
    }

    #[test]
    fn an_answer_with_a_blank_value_stays_unresolved() {
        let answers = [answer(
            IntakeField::Deliverable,
            AnswerAction::Answer,
            text("   "),
        )];
        let plan = plan(QuestionPlanInput {
            previous_answers: &answers,
            ..QuestionPlanInput::default()
        });
        assert!(!plan.complete);
        assert!(plan.remaining_fields.contains(&IntakeField::Deliverable));
        assert!(!fields(&plan.questions).contains(&IntakeField::Deliverable));
        assert!(plan.assumptions.contains(&IntakeAssumption {
            field: IntakeField::Deliverable,
            reason: AssumptionReason::Unanswered,
            value: IntakeField::Deliverable.conservative_default(OutputLanguage::Korean),
        }));
    }

    #[test]
    fn zero_and_false_answer_their_fields() {
        let input = IntakeInput {
            current_progress: Some(crate::CurrentProgress::Fraction(0.0)),
            availability_confirmed: Some(false),
            due_at: crate::Instant::from_epoch_ms(0),
            ..IntakeInput::titled("보고서")
        };
        let known = input.known_fields();
        let plan = plan(QuestionPlanInput {
            known: &known,
            ..QuestionPlanInput::default()
        });
        let asked = fields(&plan.questions);
        for field in [
            IntakeField::DueAt,
            IntakeField::CurrentProgress,
            IntakeField::AvailabilityConfirmed,
        ] {
            assert!(!asked.contains(&field), "{field:?}");
        }
    }

    #[test]
    fn round_zero_is_refused() {
        let error = plan_questions(&QuestionPlanInput {
            round: 0,
            ..QuestionPlanInput::default()
        })
        .unwrap_err();
        assert_eq!(
            error,
            DomainError::invalid("round", "round must be a positive integer")
        );
    }

    #[test]
    fn a_later_real_answer_replaces_an_earlier_skip() {
        let answers = [
            answer(IntakeField::DueAt, AnswerAction::Skip, None),
            answer(
                IntakeField::DueAt,
                AnswerAction::Answer,
                text("2026-11-20T14:59:00Z"),
            ),
        ];
        let plan = plan(QuestionPlanInput {
            round: 2,
            required_fields: &[IntakeField::DueAt],
            optional_fields: &[],
            asked_fields: &[IntakeField::DueAt],
            previous_answers: &answers,
            ..QuestionPlanInput::default()
        });
        assert!(plan.assumptions.is_empty());
        assert!(plan.complete);
        assert!(plan.remaining_fields.is_empty());
    }

    #[test]
    fn an_earlier_skip_is_not_assumed_once_the_field_is_known() {
        let answers = [answer(IntakeField::DueAt, AnswerAction::Skip, None)];
        let plan = plan(QuestionPlanInput {
            required_fields: &[IntakeField::DueAt],
            optional_fields: &[],
            known: &[IntakeField::DueAt],
            previous_answers: &answers,
            ..QuestionPlanInput::default()
        });
        assert!(plan.assumptions.is_empty());
        assert!(plan.questions.is_empty());
        assert!(plan.complete);
    }

    #[test]
    fn round_two_is_not_exhausted_when_everything_left_fits_in_it() {
        let plan = plan(QuestionPlanInput {
            round: 2,
            required_fields: &[IntakeField::DueAt],
            optional_fields: &[IntakeField::ReviewNeeded],
            known: &[IntakeField::DueAt],
            ..QuestionPlanInput::default()
        });
        assert_eq!(fields(&plan.questions), [IntakeField::ReviewNeeded]);
        assert!(plan.remaining_fields.is_empty());
        assert!(!plan.exhausted);
    }

    #[test]
    fn korean_and_english_text_cover_every_field() {
        for field in ALL {
            for language in [OutputLanguage::Korean, EN] {
                assert!(!field.prompt(language).is_empty());
                assert!(field.prompt(language).chars().count() <= 300);
                assert!(field.conservative_default(language).chars().count() <= 200);
            }
            assert!(
                field
                    .prompt(OutputLanguage::Korean)
                    .chars()
                    .any(|c| ('가'..='힣').contains(&c)),
                "{field:?}"
            );
            assert!(field.prompt(EN).is_ascii());
        }
        let assumption = IntakeAssumption {
            field: IntakeField::DueAt,
            reason: AssumptionReason::Skip,
            value: IntakeField::DueAt.conservative_default(OutputLanguage::Korean),
        };
        assert_eq!(
            assumption.draft_line(OutputLanguage::Korean),
            "마감: 마감 없음"
        );
        let english = IntakeAssumption {
            value: IntakeField::DueAt.conservative_default(EN),
            ..assumption
        };
        assert_eq!(english.draft_line(EN), "dueAt=no deadline assumed");
    }
}
