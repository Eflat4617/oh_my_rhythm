//! Goals: what approved intakes plan for (`listGoals`, SERVER-SPEC §3.6;
//! reference: `PlanService.listGoals`).

use ohmydate_domain::{DomainError, Goal, Id, Instant};
use ohmydate_store::goals;

use crate::{AppError, Unit};

/// Goals per page when the query names no limit.
pub const DEFAULT_GOAL_PAGE_LIMIT: u32 = 50;
/// Most goals per page.
pub const MAX_GOAL_PAGE_LIMIT: u32 = 100;

/// Which page of goals to list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GoalPageQuery {
    /// `nextCursor` of the previous page (`<createdAt>|<id>`).
    pub cursor: Option<String>,
    /// 1 to [`MAX_GOAL_PAGE_LIMIT`]; [`DEFAULT_GOAL_PAGE_LIMIT`] when absent.
    pub limit: Option<u32>,
}

/// A goal and the tasks its approvals created (`GoalSummary`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalSummary {
    pub goal: Goal,
    /// In step order, earlier approvals first. Ids of tasks deleted since
    /// stay: this is the set a `{goalId}` plan scope names.
    pub task_ids: Vec<Id>,
}

/// One page of goals, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalPage {
    pub items: Vec<GoalSummary>,
    pub next_cursor: Option<String>,
}

fn invalid_cursor() -> AppError {
    DomainError::invalid("/cursor", "invalid goal cursor").into()
}

fn parse_cursor(cursor: &str) -> Result<(Instant, Id), AppError> {
    let (created_at, id) = cursor.split_once('|').ok_or_else(invalid_cursor)?;
    let created_at = Instant::parse_rfc3339(created_at).map_err(|_| invalid_cursor())?;
    let id = Id::parse(id).ok_or_else(invalid_cursor)?;
    Ok((created_at, id))
}

/// The live goals, newest first (`createdAt`, then id, descending), each with
/// its tasks.
///
/// # Errors
///
/// `validation_failed` for a malformed cursor (`/cursor`) or a limit outside
/// 1–100 (`/limit`).
pub fn list(unit: &Unit<'_>, query: &GoalPageQuery) -> Result<GoalPage, AppError> {
    let limit = query.limit.unwrap_or(DEFAULT_GOAL_PAGE_LIMIT);
    if !(1..=MAX_GOAL_PAGE_LIMIT).contains(&limit) {
        return Err(DomainError::invalid(
            "/limit",
            &format!("limit must be between 1 and {MAX_GOAL_PAGE_LIMIT}"),
        )
        .into());
    }
    let before = query.cursor.as_deref().map(parse_cursor).transpose()?;
    let mut found = goals::list_newest(
        unit.connection,
        before.as_ref().map(|(created_at, id)| (*created_at, id)),
        limit + 1,
    )?;
    let more = found.len() > limit as usize;
    found.truncate(limit as usize);
    let next_cursor = match found.last() {
        Some(last) if more => Some(format!("{}|{}", last.created_at.to_rfc3339(), last.id)),
        _ => None,
    };
    let ids: Vec<Id> = found.iter().map(|goal| goal.id.clone()).collect();
    let tasks = goals::task_ids(unit.connection, &ids)?;
    let items = found
        .into_iter()
        .zip(tasks)
        .map(|(goal, (_, task_ids))| GoalSummary { goal, task_ids })
        .collect();
    Ok(GoalPage { items, next_cursor })
}

/// The tasks of a live goal in step order (the reference's
/// `resolveGoalTasks`), or `None` when the goal does not exist or was
/// deleted. Deleted tasks are included; a plan leaves them out itself.
pub fn task_ids(unit: &Unit<'_>, goal_id: &Id) -> Result<Option<Vec<Id>>, AppError> {
    match goals::get(unit.connection, goal_id)? {
        Some(goal) if goal.deleted_at.is_none() => {
            let mut found = goals::task_ids(unit.connection, std::slice::from_ref(goal_id))?;
            Ok(Some(found.pop().map(|(_, ids)| ids).unwrap_or_default()))
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::{IntakeInput, ProblemCode};
    use ohmydate_store::StoreError;

    use super::*;
    use crate::intake::{IntakeSessionCreate, create_session};
    use crate::testing::{TestApp, id};

    fn start(unit: &Unit<'_>, title: &str) -> Id {
        create_session(
            unit,
            &IntakeSessionCreate {
                input: IntakeInput::titled(title),
                ..IntakeSessionCreate::default()
            },
        )
        .unwrap()
        .session
        .goal_id
    }

    fn page(
        test: &TestApp,
        cursor: Option<String>,
        limit: Option<u32>,
    ) -> Result<GoalPage, AppError> {
        test.app
            .read(|unit| list(unit, &GoalPageQuery { cursor, limit }))
    }

    fn write<T>(test: &TestApp, work: impl FnOnce(&Unit<'_>) -> T) -> T {
        test.clock.advance_ms(1);
        test.app
            .store()
            .write(|transaction| -> Result<T, StoreError> {
                Ok(work(&Unit {
                    connection: transaction,
                    clock: test.clock.as_ref(),
                    ids: test.ids(),
                }))
            })
            .unwrap()
    }

    #[test]
    fn goals_are_listed_newest_first_and_paged_without_skipping_one_instant() {
        let test = TestApp::new();
        let oldest = write(&test, |unit| start(unit, "D"));
        // Three goals in one millisecond: ids order them.
        let same = write(&test, |unit| {
            [start(unit, "A"), start(unit, "B"), start(unit, "C")]
        });
        let deleted = write(&test, |unit| start(unit, "지운 계획"));
        test.app
            .store()
            .write(|transaction| -> Result<usize, StoreError> {
                Ok(transaction.execute(
                    "UPDATE goal SET deleted_at = 1 WHERE id = ?1",
                    [deleted.as_str()],
                )?)
            })
            .unwrap();

        let whole = page(&test, None, None).unwrap();
        let ids: Vec<Id> = whole
            .items
            .iter()
            .map(|item| item.goal.id.clone())
            .collect();
        let expected = vec![same[2].clone(), same[1].clone(), same[0].clone(), oldest];
        assert_eq!(ids, expected);
        assert_eq!(whole.next_cursor, None);

        let mut seen = Vec::new();
        let mut cursor = None;
        for _ in 0..10 {
            let one = page(&test, cursor.clone(), Some(1)).unwrap();
            assert!(one.items.len() <= 1);
            seen.extend(one.items.into_iter().map(|item| item.goal.id));
            cursor = one.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(seen, expected);
        let two = page(&test, None, Some(2)).unwrap();
        let cursor = two.next_cursor.unwrap();
        let goal = &two.items[1].goal;
        assert_eq!(
            cursor,
            format!("{}|{}", goal.created_at.to_rfc3339(), goal.id)
        );
    }

    #[test]
    fn a_malformed_cursor_or_limit_is_refused() {
        let test = TestApp::new();
        for cursor in [
            "not-a-cursor",
            "2026-11-12T00:00:00.000Z|123",
            "yesterday|0193a8f2-6c1e-7b41-9a2e-ffffffffff01",
            "|0193a8f2-6c1e-7b41-9a2e-ffffffffff01",
        ] {
            let error = page(&test, Some(cursor.into()), None).unwrap_err();
            match error {
                AppError::Domain(DomainError::ValidationFailed(issues)) => {
                    assert_eq!(issues[0].path, "/cursor", "{cursor}");
                }
                other => panic!("expected validation_failed, got {other:?}"),
            }
        }
        for limit in [0, MAX_GOAL_PAGE_LIMIT + 1] {
            let error = page(&test, None, Some(limit)).unwrap_err();
            assert!(
                matches!(&error, AppError::Domain(error) if error.code() == ProblemCode::ValidationFailed),
                "{limit}"
            );
        }
        assert!(
            page(&test, None, Some(MAX_GOAL_PAGE_LIMIT))
                .unwrap()
                .items
                .is_empty()
        );
    }

    #[test]
    fn task_ids_resolve_only_live_goals() {
        let test = TestApp::new();
        let goal = write(&test, |unit| start(unit, "목표"));
        assert_eq!(
            test.app.read(|unit| task_ids(unit, &goal)).unwrap(),
            Some(Vec::new())
        );
        assert_eq!(
            test.app.read(|unit| task_ids(unit, &id(0x55))).unwrap(),
            None
        );
        test.app
            .store()
            .write(|transaction| -> Result<usize, StoreError> {
                Ok(transaction.execute(
                    "UPDATE goal SET deleted_at = 1 WHERE id = ?1",
                    [goal.as_str()],
                )?)
            })
            .unwrap();
        assert_eq!(test.app.read(|unit| task_ids(unit, &goal)).unwrap(), None);
    }
}
