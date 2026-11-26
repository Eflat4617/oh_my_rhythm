//! Exam preparation (DECISIONS D43, PHASE4-PLAN §2.5, task A18): its
//! limits, the default outline and the split of the study time.
//!
//! A fork addition with no counterpart in the contract or the reference. An
//! exam is an appointment of kind `exam` (D38). Preparing for it makes a goal
//! that names it and one task per step, due at the exam's start and each
//! waiting for the step before; the existing plan flow schedules them. No
//! scheduler policy is added: the dues and the dependencies give the order
//! back from the exam day.

use crate::{
    DecompositionStep, DomainError, ESTIMATE_GRID_MINUTES, MAX_TITLE_LENGTH, OutputLanguage,
    StepEstimate, StepKind, trim_js, truncate_utf16, utf16_len,
};

/// Most exams one preparation names.
pub const MAX_EXAMS_PER_PREPARATION: usize = 12;
/// Fewest minutes of study for one exam.
pub const MIN_STUDY_MINUTES: u32 = 30;
/// Most minutes of study for one exam (100 hours).
pub const MAX_STUDY_MINUTES: u32 = 6_000;
/// Days before the first exam that study starts when the request names no
/// day.
pub const DEFAULT_STUDY_LEAD_DAYS: i64 = 14;
/// The default outline's shares of the study time, in percent: concepts,
/// problems, final review.
pub const OUTLINE_SHARES: [u32; 3] = [40, 40, 20];

/// Minutes of study as a request gives them: [`MIN_STUDY_MINUTES`] to
/// [`MAX_STUDY_MINUTES`] on the five-minute grid.
///
/// # Errors
///
/// `validation_failed` at `path` otherwise.
pub fn validate_study_minutes(path: &str, minutes: i64) -> Result<u32, DomainError> {
    u32::try_from(minutes)
        .ok()
        .filter(|minutes| {
            (MIN_STUDY_MINUTES..=MAX_STUDY_MINUTES).contains(minutes)
                && minutes.is_multiple_of(ESTIMATE_GRID_MINUTES)
        })
        .ok_or_else(|| {
            DomainError::invalid(
                path,
                &format!(
                    "studyMinutes must be a multiple of {ESTIMATE_GRID_MINUTES} \
                     from {MIN_STUDY_MINUTES} to {MAX_STUDY_MINUTES}"
                ),
            )
        })
}

/// The fixed words of an exam preparation in one language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExamOutlineText {
    /// After the course in the goal's title.
    pub goal: &'static str,
    /// Per outline step: the title after the course, the deliverable and the
    /// done criteria.
    pub steps: [(&'static str, &'static str, &'static str); 3],
}

impl ExamOutlineText {
    #[must_use]
    pub fn of(language: OutputLanguage) -> Self {
        match language {
            OutputLanguage::Korean => Self {
                goal: "시험 준비",
                steps: [
                    (
                        "개념 정리",
                        "시험 범위의 개념을 정리한 노트",
                        "시험 범위의 핵심 개념을 보지 않고 설명할 수 있음",
                    ),
                    (
                        "문제 풀이",
                        "시험 범위의 문제를 풀고 틀린 문제를 표시함",
                        "대표 문제를 모두 풀고 틀린 문제를 따로 모음",
                    ),
                    (
                        "최종 복습",
                        "틀린 문제와 정리 노트를 다시 봄",
                        "시험 전에 틀린 문제와 정리 노트를 한 번 더 확인함",
                    ),
                ],
            },
            OutputLanguage::English => Self {
                goal: "exam prep",
                steps: [
                    (
                        "concept review",
                        "Notes on the concepts the exam covers",
                        "The key concepts can be explained without notes",
                    ),
                    (
                        "practice problems",
                        "Problems of the exam's topics solved, missed ones marked",
                        "The representative problems are solved and the missed ones collected",
                    ),
                    (
                        "final review",
                        "Missed problems and notes gone over again",
                        "Missed problems and notes were checked once more before the exam",
                    ),
                ],
            },
        }
    }
}

/// The default outline as draft steps: concepts → problems → final review,
/// each waiting for the one before and splittable. Their estimates are the
/// shares of [`OUTLINE_SHARES`]; only the proportions count
/// ([`split_study_minutes`]).
#[must_use]
pub fn exam_outline(language: OutputLanguage) -> Vec<DecompositionStep> {
    let text = ExamOutlineText::of(language);
    let kinds = [StepKind::Work, StepKind::Work, StepKind::Review];
    text.steps
        .iter()
        .zip(OUTLINE_SHARES)
        .zip(kinds)
        .enumerate()
        .map(
            |(index, ((&(title, deliverable, done_criteria), share), kind))| DecompositionStep {
                key: format!("s{}", index + 1),
                title: title.to_owned(),
                deliverable: deliverable.to_owned(),
                done_criteria: done_criteria.to_owned(),
                kind,
                estimate: StepEstimate {
                    p50_minutes: share,
                    p90_minutes: share,
                },
                depends_on: if index == 0 {
                    Vec::new()
                } else {
                    vec![format!("s{index}")]
                },
                splittable: true,
            },
        )
        .collect()
}

/// `<course> <tail>` within [`MAX_TITLE_LENGTH`] UTF-16 units: the title of
/// a goal or a task an exam preparation makes. A long course name is cut,
/// never the tail.
#[must_use]
pub fn exam_title(course: &str, tail: &str) -> String {
    let tail = truncate_utf16(trim_js(tail), MAX_TITLE_LENGTH);
    let room = MAX_TITLE_LENGTH.saturating_sub(utf16_len(&tail) + 1);
    let course = truncate_utf16(trim_js(course), room);
    let course = trim_js(&course);
    if course.is_empty() {
        tail
    } else if tail.is_empty() {
        course.to_owned()
    } else {
        format!("{course} {tail}")
    }
}

/// Splits `study_minutes` over steps in proportion to `weights`, on the
/// five-minute grid (largest remainder): every step gets at least one grid
/// step, and the parts add up to `study_minutes` exactly. A rounding tie
/// favours the earlier step when adding and the later one when taking away.
///
/// `None` when there is no weight, a weight is 0, `study_minutes` is off
/// the grid, or it is shorter than one grid step per weight.
#[must_use]
pub fn split_study_minutes(weights: &[u32], study_minutes: u32) -> Option<Vec<u32>> {
    let grid = ESTIMATE_GRID_MINUTES;
    if weights.is_empty() || weights.contains(&0) || !study_minutes.is_multiple_of(grid) {
        return None;
    }
    let units = i128::from(study_minutes / grid);
    let count = i128::try_from(weights.len()).ok()?;
    if units < count {
        return None;
    }
    let weights: Vec<i128> = weights.iter().map(|weight| i128::from(*weight)).collect();
    let total: i128 = weights.iter().sum();
    let mut parts: Vec<i128> = weights
        .iter()
        .map(|weight| (units * weight / total).max(1))
        .collect();
    // How far a part is below its exact share, in units of 1 / total.
    let behind = |parts: &[i128], index: usize| units * weights[index] - parts[index] * total;
    let mut sum: i128 = parts.iter().sum();
    while sum < units {
        let mut best = 0;
        for index in 1..parts.len() {
            if behind(&parts, index) > behind(&parts, best) {
                best = index;
            }
        }
        parts[best] += 1;
        sum += 1;
    }
    while sum > units {
        let mut pick: Option<usize> = None;
        for index in 0..parts.len() {
            if parts[index] > 1
                && pick.is_none_or(|chosen| behind(&parts, index) <= behind(&parts, chosen))
            {
                pick = Some(index);
            }
        }
        let index = pick?;
        parts[index] -= 1;
        sum -= 1;
    }
    parts
        .into_iter()
        .map(|part| u32::try_from(part * i128::from(grid)).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval_order;

    fn path_of(error: DomainError) -> String {
        match error {
            DomainError::ValidationFailed(issues) => {
                assert_eq!(issues.len(), 1);
                issues[0].path.clone()
            }
            other => panic!("expected validation_failed, got {other:?}"),
        }
    }

    #[test]
    fn study_minutes_are_thirty_to_six_thousand_on_the_grid() {
        for minutes in [30, 35, 180, 600, 5_995, 6_000] {
            assert_eq!(
                validate_study_minutes("/m", minutes),
                Ok(u32::try_from(minutes).unwrap())
            );
        }
        for minutes in [-30, 0, 5, 25, 29, 31, 182, 6_005, 6_010, i64::MAX] {
            assert_eq!(
                path_of(validate_study_minutes("/m", minutes).unwrap_err()),
                "/m",
                "{minutes}"
            );
        }
    }

    #[test]
    fn the_outline_splits_forty_forty_twenty() {
        assert_eq!(
            split_study_minutes(&OUTLINE_SHARES, 600),
            Some(vec![240, 240, 120])
        );
        assert_eq!(
            split_study_minutes(&OUTLINE_SHARES, 180),
            Some(vec![75, 70, 35]),
            "36 grid steps: 14.4, 14.4, 7.2; the earlier tie gets the spare step"
        );
        assert_eq!(
            split_study_minutes(&OUTLINE_SHARES, 30),
            Some(vec![15, 10, 5])
        );
        assert_eq!(
            split_study_minutes(&OUTLINE_SHARES, 6_000),
            Some(vec![2_400, 2_400, 1_200])
        );
    }

    #[test]
    fn a_split_adds_up_to_the_study_time_with_a_grid_step_for_each() {
        let cases: [&[u32]; 6] = [
            &OUTLINE_SHARES,
            &[1],
            &[45, 90, 30],
            &[5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 600],
            &[100_000, 5, 5],
            &[7, 11, 13, 17, 19],
        ];
        for weights in cases {
            let least = u32::try_from(weights.len()).unwrap() * ESTIMATE_GRID_MINUTES;
            for study in (least.max(MIN_STUDY_MINUTES)..=MAX_STUDY_MINUTES).step_by(5) {
                let parts = split_study_minutes(weights, study).unwrap();
                assert_eq!(parts.len(), weights.len());
                assert_eq!(parts.iter().sum::<u32>(), study, "{weights:?} {study}");
                for (part, weight) in parts.iter().zip(weights.iter()) {
                    assert!(*part >= ESTIMATE_GRID_MINUTES, "{weights:?} {study}");
                    assert_eq!(part % ESTIMATE_GRID_MINUTES, 0);
                    // Within one grid step of the exact share, unless the
                    // small steps' floor of one step took it away.
                    let exact = f64::from(study) * f64::from(*weight)
                        / weights.iter().map(|w| f64::from(*w)).sum::<f64>();
                    let lifted = weights
                        .iter()
                        .filter(|w| {
                            f64::from(study) * f64::from(**w)
                                / weights.iter().map(|w| f64::from(*w)).sum::<f64>()
                                < f64::from(ESTIMATE_GRID_MINUTES)
                        })
                        .count();
                    if lifted == 0 {
                        assert!(
                            (f64::from(*part) - exact).abs() < f64::from(ESTIMATE_GRID_MINUTES),
                            "{weights:?} {study}: {part} vs {exact}"
                        );
                    }
                }
            }
        }
        // A tiny step is lifted to one grid step, taken from the largest.
        assert_eq!(
            split_study_minutes(&[100_000, 5, 5], 30),
            Some(vec![20, 5, 5])
        );
        // As short as one grid step a step.
        assert_eq!(split_study_minutes(&[5; 12], 60), Some(vec![5; 12]));
    }

    #[test]
    fn a_split_is_refused_when_it_cannot_give_each_step_a_grid_step() {
        assert_eq!(split_study_minutes(&[], 60), None);
        assert_eq!(split_study_minutes(&[30, 0], 60), None);
        assert_eq!(split_study_minutes(&OUTLINE_SHARES, 32), None);
        assert_eq!(split_study_minutes(&[5; 12], 55), None);
        assert_eq!(split_study_minutes(&OUTLINE_SHARES, 10), None);
    }

    #[test]
    fn the_outline_is_a_chain_of_three_splittable_steps_in_both_languages() {
        for language in [OutputLanguage::Korean, OutputLanguage::English] {
            let steps = exam_outline(language);
            let keys: Vec<&str> = steps.iter().map(|step| step.key.as_str()).collect();
            assert_eq!(keys, ["s1", "s2", "s3"]);
            assert!(steps[0].depends_on.is_empty());
            assert_eq!(steps[1].depends_on, ["s1"]);
            assert_eq!(steps[2].depends_on, ["s2"]);
            assert!(steps.iter().all(|step| step.splittable));
            let shares: Vec<u32> = steps.iter().map(|step| step.estimate.p50_minutes).collect();
            assert_eq!(shares, OUTLINE_SHARES);
            let ordered: Vec<&str> = approval_order(&steps)
                .unwrap()
                .into_iter()
                .map(|step| step.key.as_str())
                .collect();
            assert_eq!(ordered, ["s1", "s2", "s3"]);
            assert!(steps.iter().all(|step| {
                !step.title.is_empty()
                    && !step.deliverable.is_empty()
                    && !step.done_criteria.is_empty()
            }));
        }
        let korean: Vec<String> = exam_outline(OutputLanguage::Korean)
            .into_iter()
            .map(|step| step.title)
            .collect();
        assert_eq!(korean, ["개념 정리", "문제 풀이", "최종 복습"]);
    }

    #[test]
    fn a_title_cuts_the_course_and_keeps_the_tail() {
        assert_eq!(exam_title("자료구조", "개념 정리"), "자료구조 개념 정리");
        assert_eq!(
            exam_title("  자료구조 ", " 시험 준비 "),
            "자료구조 시험 준비"
        );
        let long = "가".repeat(300);
        let title = exam_title(&long, "최종 복습");
        assert_eq!(utf16_len(&title), MAX_TITLE_LENGTH);
        assert!(title.ends_with(" 최종 복습"));
        // Astral letters count two units and are never split.
        let title = exam_title(&"😀".repeat(150), "문제 풀이");
        assert!(utf16_len(&title) <= MAX_TITLE_LENGTH);
        assert!(title.ends_with(" 문제 풀이"));
        assert!(title.starts_with('😀'));
        // A tail as long as a title leaves no room for the course.
        let tail = "나".repeat(MAX_TITLE_LENGTH);
        assert_eq!(exam_title("자료구조", &tail), tail);
        assert_eq!(exam_title("자료구조", " "), "자료구조");
    }
}
