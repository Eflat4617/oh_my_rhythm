//! Task use-cases: the native task model that replaces the Vikunja provider.
//!
//! The reference behaviour is `InMemoryTaskRepository`
//! (`packages/provider-native/src/in-memory/task-repository.ts`) plus
//! `TaskService` (`services/api/src/application/task-service.ts`). One rule
//! is deliberately different and matches what the Vikunja-backed core does in
//! production (ADR-016, FU-81): deleting a task removes it from the
//! `dependsOn` list of the tasks that depended on it.
//!
//! The fork adds what Rhythm's calendar todos had (DECISIONS D4): a due can be
//! a whole day (`dueDate`, stored as the start of the next day in the owner's
//! time zone), a reminder and an origin. The reference has no date-only due
//! (SERVER-SPEC §4.8); the HTTP contract still cannot send one.

use ohmydate_domain::{
    CalendarDate, DependencyEdge, DomainError, Id, Instant, Task, TaskCreate, TaskDue, TaskGoal,
    TaskOrigin, TaskPatch, TaskStatus, Version, assert_acyclic, check_reminder,
    validate_task_create, validate_task_patch,
};
use ohmydate_store::{PageAfter, projects, tasks};

pub use ohmydate_store::tasks::TaskFilter;

use crate::cursor::{self, Page, PageQuery};
use crate::local::OwnerZone;
use crate::{AppError, Unit};

/// Most local days [`list_due_between`] covers at once.
pub const MAX_DUE_RANGE_DAYS: i64 = 366;

/// A live task, or `None` when it does not exist or was deleted.
pub fn get(unit: &Unit<'_>, id: &Id) -> Result<Option<Task>, AppError> {
    Ok(tasks::get(unit.connection, id)?.filter(|task| task.deleted_at.is_none()))
}

/// Live tasks, oldest first.
pub fn list(
    unit: &Unit<'_>,
    filter: &TaskFilter,
    query: &PageQuery,
) -> Result<Page<Task>, AppError> {
    let (after, limit) = cursor::resolve(query)?;
    let rows = tasks::list(unit.connection, filter, after.as_ref(), limit + 1)?;
    Ok(cursor::page(rows, limit, |task| PageAfter {
        created_at: task.created_at,
        id: task.id.clone(),
    }))
}

pub(crate) fn require_live(unit: &Unit<'_>, id: &Id) -> Result<Task, AppError> {
    get(unit, id)?.ok_or_else(|| DomainError::not_found("task", id).into())
}

pub(crate) fn require_version(task: &Task, expected: Version) -> Result<(), AppError> {
    if task.version == expected {
        Ok(())
    } else {
        Err(DomainError::VersionConflict {
            expected,
            actual: Some(task.version),
        }
        .into())
    }
}

fn require_project(unit: &Unit<'_>, id: &Id) -> Result<(), AppError> {
    match projects::get(unit.connection, id)? {
        Some(_) => Ok(()),
        None => Err(DomainError::not_found("project", id).into()),
    }
}

/// Every dependency must be a live task; the graph with this task's new edges
/// must stay acyclic.
fn check_dependencies(unit: &Unit<'_>, task_id: &Id, depends_on: &[Id]) -> Result<(), AppError> {
    for dependency in depends_on {
        // A task cannot wait for itself; report it as a cycle, not as a
        // missing task (a task being created does not exist yet).
        if dependency != task_id {
            require_live(unit, dependency)?;
        }
    }
    let mut edges: Vec<DependencyEdge> = tasks::live_edges(unit.connection)?
        .into_iter()
        .filter(|edge| edge.task_id != *task_id)
        .collect();
    edges.extend(depends_on.iter().map(|dependency| DependencyEdge {
        task_id: task_id.clone(),
        depends_on_task_id: dependency.clone(),
    }));
    assert_acyclic(&edges)?;
    Ok(())
}

/// The stored form of a due: the instant, and whether it is a whole day. An
/// all-day due is stored as the start of the next day in the owner's zone.
fn place_due(unit: &Unit<'_>, due: Option<TaskDue>) -> Result<(Option<Instant>, bool), AppError> {
    match due {
        None => Ok((None, false)),
        Some(TaskDue::At(at)) => Ok((Some(at), false)),
        Some(TaskDue::Day(date)) => {
            let at = OwnerZone::of_owner(unit)?.end_of(date).ok_or_else(|| {
                DomainError::invalid("dueDate", "dueDate is outside the supported range")
            })?;
            Ok((Some(at), true))
        }
    }
}

/// Creates a task. Without a project it goes to the Inbox.
pub fn create(unit: &Unit<'_>, input: &TaskCreate) -> Result<Task, AppError> {
    create_in_goal(unit, input, None)
}

/// [`create`], with the task placed in a goal's list. Only an intake approval
/// does this (`crate::intake::approve_draft`).
pub(crate) fn create_in_goal(
    unit: &Unit<'_>,
    input: &TaskCreate,
    goal: Option<TaskGoal>,
) -> Result<Task, AppError> {
    let normalized = validate_task_create(input)?;
    let (due_at, due_all_day) = place_due(unit, normalized.due)?;
    let project_id = match normalized.project_id {
        Some(project_id) => {
            require_project(unit, &project_id)?;
            project_id
        }
        None => crate::projects::inbox(unit)?.id,
    };
    let id = unit.ids.next_id();
    check_dependencies(unit, &id, &normalized.depends_on)?;
    let now = unit.clock.now();
    let task = Task {
        id,
        project_id,
        title: normalized.title,
        description: normalized.description,
        status: normalized.status,
        due_at,
        due_all_day,
        reminder_minutes: normalized.reminder_minutes,
        origin: normalized.origin,
        splittable: normalized.splittable,
        session: normalized.session,
        priority: normalized.priority,
        depends_on: normalized.depends_on,
        goal,
        version: Version::INITIAL,
        created_at: now,
        updated_at: now,
        deleted_at: None,
    };
    tasks::insert(unit.connection, &task)?;
    Ok(task)
}

/// Applies a partial update when `expected` is the current version.
pub fn update(
    unit: &Unit<'_>,
    id: &Id,
    patch: &TaskPatch,
    expected: Version,
) -> Result<Task, AppError> {
    let normalized = validate_task_patch(patch)?;
    if let Some(project_id) = &normalized.project_id {
        require_project(unit, project_id)?;
    }
    // Order as in the reference: unknown id is 404, then a stale version is
    // 412, and only then a deleted task is 404.
    let current =
        tasks::get(unit.connection, id)?.ok_or_else(|| DomainError::not_found("task", id))?;
    require_version(&current, expected)?;
    if current.deleted_at.is_some() {
        return Err(DomainError::not_found("task", id).into());
    }
    let (due_at, due_all_day) = match normalized.due {
        Some(due) => place_due(unit, due)?,
        None => (current.due_at, current.due_all_day),
    };
    let reminder_minutes = match normalized.reminder_minutes {
        Some(reminder) => reminder,
        // A reminder belongs to a due: clearing the due clears it.
        None if due_at.is_none() => None,
        None => current.reminder_minutes,
    };
    check_reminder(due_at.map(|_| due_all_day), reminder_minutes)?;
    let depends_on = normalized
        .depends_on
        .unwrap_or_else(|| current.depends_on.clone());
    check_dependencies(unit, id, &depends_on)?;

    let finished = current.status != TaskStatus::Done;
    let task = Task {
        id: current.id,
        project_id: normalized.project_id.unwrap_or(current.project_id),
        title: normalized.title.unwrap_or(current.title),
        description: normalized.description.unwrap_or(current.description),
        status: normalized.status.unwrap_or(current.status),
        due_at,
        due_all_day,
        reminder_minutes,
        origin: normalized.origin.unwrap_or(current.origin),
        splittable: normalized.splittable.unwrap_or(current.splittable),
        session: normalized.session.unwrap_or(current.session),
        priority: normalized.priority.unwrap_or(current.priority),
        depends_on,
        goal: current.goal,
        version: current.version.next(),
        created_at: current.created_at,
        updated_at: unit.clock.now(),
        deleted_at: None,
    };
    tasks::update(unit.connection, &task)?;
    if finished && task.status == TaskStatus::Done {
        crate::blocks::release_unstarted(unit, &task.id, task.updated_at)?;
    }
    Ok(task)
}

/// Marks a task done. Completing a done task changes nothing (same version).
/// Its blocks that have not started leave the plans
/// ([`crate::blocks::release_unstarted`], DECISIONS D29), as when an update
/// sets it done.
pub fn complete(unit: &Unit<'_>, id: &Id, expected: Version) -> Result<Task, AppError> {
    let current = require_live(unit, id)?;
    require_version(&current, expected)?;
    if current.status == TaskStatus::Done {
        return Ok(current);
    }
    let task = Task {
        status: TaskStatus::Done,
        version: current.version.next(),
        updated_at: unit.clock.now(),
        ..current
    };
    tasks::update(unit.connection, &task)?;
    crate::blocks::release_unstarted(unit, &task.id, task.updated_at)?;
    Ok(task)
}

/// Soft-deletes a task and returns its new version. Tasks that depended on it
/// lose that dependency and get a new version. Its blocks that have not
/// started leave the plans ([`crate::blocks::release_unstarted`], DECISIONS
/// D29).
pub fn delete(unit: &Unit<'_>, id: &Id, expected: Version) -> Result<Version, AppError> {
    let current = require_live(unit, id)?;
    require_version(&current, expected)?;
    let now = unit.clock.now();
    for dependent_id in tasks::dependents_of(unit.connection, id)? {
        let dependent = require_live(unit, &dependent_id)?;
        let depends_on = dependent
            .depends_on
            .iter()
            .filter(|dependency| *dependency != id)
            .cloned()
            .collect();
        tasks::update(
            unit.connection,
            &Task {
                depends_on,
                version: dependent.version.next(),
                updated_at: now,
                ..dependent
            },
        )?;
    }
    let deleted = Task {
        version: current.version.next(),
        updated_at: now,
        deleted_at: Some(now),
        ..current
    };
    tasks::update(unit.connection, &deleted)?;
    crate::blocks::release_unstarted(unit, &deleted.id, now)?;
    Ok(deleted.version)
}

/// Live tasks due on a local day from `from` through `to` (at most
/// [`MAX_DUE_RANGE_DAYS`] days, the owner's time zone), whatever their
/// status: the calendar's view of tasks. Ordered by day, all-day tasks first
/// within a day, then by due time and creation.
pub fn list_due_between(
    unit: &Unit<'_>,
    from: CalendarDate,
    to: CalendarDate,
) -> Result<Vec<Task>, AppError> {
    let span = to.days_since_epoch() - from.days_since_epoch();
    if span < 0 {
        return Err(DomainError::invalid("to", "to must not be before from").into());
    }
    if span >= MAX_DUE_RANGE_DAYS {
        return Err(DomainError::invalid(
            "to",
            &format!("the range must be at most {MAX_DUE_RANGE_DAYS} days"),
        )
        .into());
    }
    let zone = OwnerZone::of_owner(unit)?;
    let start = zone
        .start_of(from)
        .ok_or_else(|| DomainError::invalid("from", "from is outside the supported range"))?;
    let end = zone
        .end_of(to)
        .ok_or_else(|| DomainError::invalid("to", "to is outside the supported range"))?;
    let mut listed = tasks::due_within(unit.connection, start, end)?;
    // The store orders by instant, where an all-day due (the start of the
    // next day) comes after every timed due of its day.
    listed.sort_by_key(|task| (zone.due_date(task), !task.due_all_day));
    Ok(listed)
}

/// Live tasks that are not done. With `due_through`, only those due on that
/// local day or before it, overdue ones included ("오늘까지 할 일"); tasks
/// without a due are then left out. Ordered by due day (all-day first within
/// a day) and due time, tasks without a due last, then by creation.
pub fn list_open(
    unit: &Unit<'_>,
    due_through: Option<CalendarDate>,
) -> Result<Vec<Task>, AppError> {
    let zone = OwnerZone::of_owner(unit)?;
    let before = due_through
        .map(|date| {
            zone.end_of(date).ok_or_else(|| {
                DomainError::invalid("dueThrough", "dueThrough is outside the supported range")
            })
        })
        .transpose()?;
    let mut listed = tasks::open(unit.connection, before)?;
    listed.sort_by_key(|task| {
        (
            task.due_at.is_none(),
            zone.due_date(task),
            !task.due_all_day,
            task.due_at,
        )
    });
    Ok(listed)
}

/// Live tasks made from `origin`, oldest first.
pub fn list_by_origin(unit: &Unit<'_>, origin: &TaskOrigin) -> Result<Vec<Task>, AppError> {
    Ok(tasks::with_origin(unit.connection, origin)?)
}

/// Appends one dependency edge and returns the updated task.
pub fn add_dependency(
    unit: &Unit<'_>,
    id: &Id,
    depends_on_task_id: &Id,
    expected: Version,
) -> Result<Task, AppError> {
    let current = require_live(unit, id)?;
    let mut depends_on = current.depends_on;
    if !depends_on.contains(depends_on_task_id) {
        depends_on.push(depends_on_task_id.clone());
    }
    update(
        unit,
        id,
        &TaskPatch {
            depends_on: Some(depends_on),
            ..TaskPatch::default()
        },
        expected,
    )
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::{ProblemCode, SessionWindow, TaskPriority};

    use super::*;
    use crate::testing::{TestApp, id};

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

    fn titled(title: &str) -> TaskCreate {
        TaskCreate {
            title: title.into(),
            ..TaskCreate::default()
        }
    }

    fn new_task(test: &TestApp, title: &str) -> Task {
        run(test, |unit| create(unit, &titled(title))).unwrap()
    }

    fn code(error: &AppError) -> ProblemCode {
        match error {
            AppError::Domain(error) => error.code(),
            other => panic!("expected a domain error, got {other:?}"),
        }
    }

    fn patch_title(title: &str) -> TaskPatch {
        TaskPatch {
            title: Some(title.into()),
            ..TaskPatch::default()
        }
    }

    fn v(value: u32) -> Version {
        Version::new(value).unwrap()
    }

    #[test]
    fn a_task_without_a_project_goes_to_the_inbox_with_defaults() {
        let test = TestApp::new();
        let task = new_task(&test, "Read papers");
        let inbox = test.app.read(crate::projects::inbox).unwrap();
        assert_eq!(task.project_id, inbox.id);
        assert_eq!(task.status, TaskStatus::Todo);
        assert_eq!(task.priority, TaskPriority::DEFAULT);
        assert_eq!(task.version, Version::INITIAL);
        assert!(!task.splittable);
        assert_eq!(task.created_at, task.updated_at);
        assert_eq!(
            test.app.read(|unit| get(unit, &task.id)).unwrap(),
            Some(task)
        );
    }

    #[test]
    fn create_rejects_unknown_projects_dependencies_and_bad_input() {
        let test = TestApp::new();
        let unknown_project = run(&test, |unit| {
            create(
                unit,
                &TaskCreate {
                    project_id: Some(id(1)),
                    ..titled("x")
                },
            )
        });
        assert_eq!(code(&unknown_project.unwrap_err()), ProblemCode::NotFound);

        let unknown_dependency = run(&test, |unit| {
            create(
                unit,
                &TaskCreate {
                    depends_on: Some(vec![id(2)]),
                    ..titled("x")
                },
            )
        });
        assert_eq!(
            code(&unknown_dependency.unwrap_err()),
            ProblemCode::NotFound
        );

        let blank = run(&test, |unit| create(unit, &titled("  ")));
        assert_eq!(code(&blank.unwrap_err()), ProblemCode::ValidationFailed);

        let page = test
            .app
            .read(|unit| list(unit, &TaskFilter::default(), &PageQuery::default()));
        assert!(
            page.unwrap().items.is_empty(),
            "failed creates must not leave rows"
        );
    }

    #[test]
    fn update_changes_fields_clears_nullable_ones_and_bumps_the_version() {
        let test = TestApp::new();
        let created = run(&test, |unit| {
            create(
                unit,
                &TaskCreate {
                    description: Some("notes".into()),
                    due_at: Some("2026-11-20T23:59:00+09:00".into()),
                    session: Some(SessionWindow {
                        min_minutes: 30,
                        max_minutes: 90,
                    }),
                    ..titled("Draft")
                },
            )
        })
        .unwrap();

        let updated = run(&test, |unit| {
            update(
                unit,
                &created.id,
                &TaskPatch {
                    title: Some("Final".into()),
                    description: Some(None),
                    due_at: Some(None),
                    status: Some(TaskStatus::InProgress),
                    ..TaskPatch::default()
                },
                v(1),
            )
        })
        .unwrap();
        assert_eq!(updated.title, "Final");
        assert_eq!(updated.description, None);
        assert_eq!(updated.due_at, None);
        assert_eq!(
            updated.session, created.session,
            "an absent field keeps its value"
        );
        assert_eq!(updated.status, TaskStatus::InProgress);
        assert_eq!(updated.version, v(2));
        assert_eq!(updated.created_at, created.created_at);
        assert!(updated.updated_at > created.updated_at);
    }

    #[test]
    fn a_stale_version_is_a_conflict_and_changes_nothing() {
        let test = TestApp::new();
        let task = new_task(&test, "Draft");
        run(&test, |unit| {
            update(unit, &task.id, &patch_title("Second"), v(1))
        })
        .unwrap();
        let stale = run(&test, |unit| {
            update(unit, &task.id, &patch_title("Third"), v(1))
        });
        match stale.unwrap_err() {
            AppError::Domain(DomainError::VersionConflict { expected, actual }) => {
                assert_eq!((expected, actual), (v(1), Some(v(2))));
            }
            other => panic!("expected a version conflict, got {other:?}"),
        }
        let stored = test.app.read(|unit| get(unit, &task.id)).unwrap().unwrap();
        assert_eq!(stored.title, "Second");
    }

    #[test]
    fn update_error_order_is_missing_then_stale_then_deleted() {
        let test = TestApp::new();
        let missing = run(&test, |unit| update(unit, &id(7), &patch_title("x"), v(1)));
        assert_eq!(code(&missing.unwrap_err()), ProblemCode::NotFound);

        let task = new_task(&test, "Draft");
        run(&test, |unit| delete(unit, &task.id, v(1))).unwrap();
        let stale_on_deleted = run(&test, |unit| {
            update(unit, &task.id, &patch_title("x"), v(1))
        });
        assert_eq!(
            code(&stale_on_deleted.unwrap_err()),
            ProblemCode::VersionConflict
        );
        let current_on_deleted = run(&test, |unit| {
            update(unit, &task.id, &patch_title("x"), v(2))
        });
        assert_eq!(
            code(&current_on_deleted.unwrap_err()),
            ProblemCode::NotFound
        );
    }

    #[test]
    fn completing_is_idempotent_and_checks_the_version() {
        let test = TestApp::new();
        let task = new_task(&test, "Draft");
        let stale = run(&test, |unit| complete(unit, &task.id, v(9)));
        assert_eq!(code(&stale.unwrap_err()), ProblemCode::VersionConflict);

        let done = run(&test, |unit| complete(unit, &task.id, v(1))).unwrap();
        assert_eq!((done.status, done.version), (TaskStatus::Done, v(2)));
        let again = run(&test, |unit| complete(unit, &task.id, v(2))).unwrap();
        assert_eq!(
            again, done,
            "completing a done task must not bump the version"
        );

        let missing = run(&test, |unit| complete(unit, &id(7), v(1)));
        assert_eq!(code(&missing.unwrap_err()), ProblemCode::NotFound);
    }

    #[test]
    fn a_deleted_task_disappears_and_cannot_be_deleted_twice() {
        let test = TestApp::new();
        let task = new_task(&test, "Draft");
        let stale = run(&test, |unit| delete(unit, &task.id, v(3)));
        assert_eq!(code(&stale.unwrap_err()), ProblemCode::VersionConflict);

        assert_eq!(
            run(&test, |unit| delete(unit, &task.id, v(1))).unwrap(),
            v(2)
        );
        assert_eq!(test.app.read(|unit| get(unit, &task.id)).unwrap(), None);
        let page = test
            .app
            .read(|unit| list(unit, &TaskFilter::default(), &PageQuery::default()));
        assert!(page.unwrap().items.is_empty());
        let twice = run(&test, |unit| delete(unit, &task.id, v(2)));
        assert_eq!(code(&twice.unwrap_err()), ProblemCode::NotFound);
    }

    #[test]
    fn deleting_a_task_releases_the_tasks_that_waited_for_it() {
        let test = TestApp::new();
        let first = new_task(&test, "first");
        let other = new_task(&test, "other");
        let waiting = run(&test, |unit| {
            create(
                unit,
                &TaskCreate {
                    depends_on: Some(vec![first.id.clone(), other.id.clone()]),
                    ..titled("waiting")
                },
            )
        })
        .unwrap();

        run(&test, |unit| delete(unit, &first.id, v(1))).unwrap();
        let released = test
            .app
            .read(|unit| get(unit, &waiting.id))
            .unwrap()
            .unwrap();
        assert_eq!(released.depends_on, vec![other.id.clone()]);
        assert_eq!(released.version, v(2));
        // The released task stays editable: its remaining edges are all live.
        run(&test, |unit| {
            update(unit, &waiting.id, &patch_title("still editable"), v(2))
        })
        .unwrap();
        let untouched = test.app.read(|unit| get(unit, &other.id)).unwrap().unwrap();
        assert_eq!(untouched.version, v(1));
    }

    #[test]
    fn dependencies_append_once_and_cycles_are_refused() {
        let test = TestApp::new();
        let (a, b, c) = (
            new_task(&test, "a"),
            new_task(&test, "b"),
            new_task(&test, "c"),
        );
        let b2 = run(&test, |unit| add_dependency(unit, &b.id, &a.id, v(1))).unwrap();
        assert_eq!(
            (b2.depends_on.clone(), b2.version),
            (vec![a.id.clone()], v(2))
        );
        let c2 = run(&test, |unit| add_dependency(unit, &c.id, &b.id, v(1))).unwrap();
        assert_eq!(c2.depends_on, vec![b.id.clone()]);

        // Adding the same edge again keeps one edge (the version still moves,
        // as in the reference).
        let b3 = run(&test, |unit| add_dependency(unit, &b.id, &a.id, v(2))).unwrap();
        assert_eq!((b3.depends_on, b3.version), (vec![a.id.clone()], v(3)));

        let cycle = run(&test, |unit| add_dependency(unit, &a.id, &c.id, v(1)));
        match cycle.unwrap_err() {
            AppError::Domain(DomainError::DependencyCycle(path)) => {
                assert_eq!(path.first(), path.last());
                assert_eq!(path.len(), 4);
            }
            other => panic!("expected a cycle, got {other:?}"),
        }
        let own = run(&test, |unit| add_dependency(unit, &a.id, &a.id, v(1)));
        assert_eq!(code(&own.unwrap_err()), ProblemCode::DependencyCycle);
        let unknown = run(&test, |unit| add_dependency(unit, &a.id, &id(7), v(1)));
        assert_eq!(code(&unknown.unwrap_err()), ProblemCode::NotFound);
        let a_now = test.app.read(|unit| get(unit, &a.id)).unwrap().unwrap();
        assert_eq!((a_now.depends_on.len(), a_now.version), (0, v(1)));
    }

    #[test]
    fn listing_filters_and_pages() {
        let test = TestApp::new();
        let project = run(&test, |unit| crate::projects::create(unit, "Thesis")).unwrap();
        for index in 0..5 {
            let input = TaskCreate {
                project_id: (index % 2 == 0).then(|| project.id.clone()),
                ..titled(&format!("t{index}"))
            };
            let task = run(&test, |unit| create(unit, &input)).unwrap();
            if index == 4 {
                run(&test, |unit| complete(unit, &task.id, v(1))).unwrap();
            }
        }
        let titles = |filter: &TaskFilter, query: &PageQuery| -> (Vec<String>, Option<String>) {
            let page = test.app.read(|unit| list(unit, filter, query)).unwrap();
            (
                page.items.into_iter().map(|task| task.title).collect(),
                page.next_cursor,
            )
        };
        let all = TaskFilter::default();
        let (first, cursor) = titles(
            &all,
            &PageQuery {
                cursor: None,
                limit: Some(3),
            },
        );
        assert_eq!(first, ["t0", "t1", "t2"]);
        let (rest, end) = titles(
            &all,
            &PageQuery {
                cursor,
                limit: Some(3),
            },
        );
        assert_eq!(rest, ["t3", "t4"]);
        assert_eq!(end, None);

        let in_project = TaskFilter {
            project_id: Some(project.id.clone()),
            status: None,
        };
        assert_eq!(
            titles(&in_project, &PageQuery::default()).0,
            ["t0", "t2", "t4"]
        );
        let done = TaskFilter {
            project_id: None,
            status: Some(TaskStatus::Done),
        };
        assert_eq!(titles(&done, &PageQuery::default()).0, ["t4"]);

        let bad = test.app.read(|unit| {
            list(
                unit,
                &all,
                &PageQuery {
                    cursor: Some("%%".into()),
                    limit: None,
                },
            )
        });
        assert_eq!(code(&bad.unwrap_err()), ProblemCode::ValidationFailed);
    }

    fn date(text: &str) -> CalendarDate {
        CalendarDate::parse(text).unwrap()
    }

    fn at(text: &str) -> Instant {
        Instant::parse_rfc3339(text).unwrap()
    }

    fn reminder(minutes: i64) -> Option<ohmydate_domain::ReminderMinutes> {
        ohmydate_domain::ReminderMinutes::new(minutes)
    }

    fn notice(external_id: &str) -> TaskOrigin {
        TaskOrigin {
            kind: ohmydate_domain::TaskOriginKind::Notice,
            reference: vec!["sogang-notice".into(), external_id.into()],
        }
    }

    fn all_day(title: &str, day: &str) -> TaskCreate {
        TaskCreate {
            due_date: Some(day.into()),
            ..titled(title)
        }
    }

    fn timed(title: &str, due_at: &str) -> TaskCreate {
        TaskCreate {
            due_at: Some(due_at.into()),
            ..titled(title)
        }
    }

    fn zone(test: &TestApp) -> OwnerZone {
        test.app.read(OwnerZone::of_owner).unwrap()
    }

    fn titles(tasks: Vec<Task>) -> Vec<String> {
        tasks.into_iter().map(|task| task.title).collect()
    }

    fn move_owner_to(test: &TestApp, time_zone: &str) {
        let current = test.app.read(crate::settings::owner).unwrap();
        run(test, |unit| {
            crate::settings::update(
                unit,
                &crate::settings::SettingsPatch {
                    time_zone: Some(time_zone.into()),
                    ..crate::settings::SettingsPatch::default()
                },
                current.version,
            )
        })
        .unwrap();
    }

    #[test]
    fn an_all_day_due_is_stored_as_the_start_of_the_next_local_day() {
        let test = TestApp::new();
        let task = run(&test, |unit| {
            create(
                unit,
                &TaskCreate {
                    reminder_minutes: Some(1440),
                    origin: Some(notice("100")),
                    ..all_day("시험", "2026-11-20")
                },
            )
        })
        .unwrap();
        // Asia/Seoul: 2026-11-21T00:00+09:00.
        assert_eq!(task.due_at, Some(at("2026-11-20T15:00:00Z")));
        assert!(task.due_all_day);
        assert_eq!(task.reminder_minutes, reminder(1440));
        assert_eq!(task.origin, Some(notice("100")));
        assert_eq!(zone(&test).due_date(&task), Some(date("2026-11-20")));
        assert_eq!(
            test.app.read(|unit| get(unit, &task.id)).unwrap(),
            Some(task.clone())
        );

        let timed_task = run(&test, |unit| {
            create(unit, &timed("발표", "2026-11-20T23:59:00+09:00"))
        })
        .unwrap();
        assert!(!timed_task.due_all_day);
        assert_eq!(zone(&test).due_date(&timed_task), Some(date("2026-11-20")));
    }

    #[test]
    fn an_all_day_due_keeps_its_day_across_a_clock_change() {
        let test = TestApp::new();
        move_owner_to(&test, "America/New_York");
        // 2026-03-08 is 23 hours long in New York.
        let before = run(&test, |unit| create(unit, &all_day("before", "2026-03-07"))).unwrap();
        let on = run(&test, |unit| create(unit, &all_day("on", "2026-03-08"))).unwrap();
        assert_eq!(before.due_at, Some(at("2026-03-08T05:00:00Z")));
        assert_eq!(on.due_at, Some(at("2026-03-09T04:00:00Z")));
        let zone = zone(&test);
        assert_eq!(zone.due_date(&before), Some(date("2026-03-07")));
        assert_eq!(zone.due_date(&on), Some(date("2026-03-08")));
        let listed = test
            .app
            .read(|unit| list_due_between(unit, date("2026-03-08"), date("2026-03-08")))
            .unwrap();
        assert_eq!(titles(listed), ["on"]);
    }

    #[test]
    fn create_refuses_bad_calendar_fields_and_writes_nothing() {
        let test = TestApp::new();
        for (input, path) in [
            (
                TaskCreate {
                    reminder_minutes: Some(10),
                    ..titled("no due")
                },
                "reminderMinutes",
            ),
            (
                TaskCreate {
                    reminder_minutes: Some(30),
                    ..all_day("all day", "2026-11-20")
                },
                "reminderMinutes",
            ),
            (
                TaskCreate {
                    due_at: Some("2026-11-20T09:00:00Z".into()),
                    ..all_day("both", "2026-11-20")
                },
                "dueDate",
            ),
            (all_day("before 1970", "1969-12-30"), "dueDate"),
            (all_day("after 9999", "9999-12-31"), "dueDate"),
            (
                TaskCreate {
                    origin: Some(TaskOrigin {
                        kind: ohmydate_domain::TaskOriginKind::Cybercampus,
                        reference: vec!["course".into()],
                    }),
                    ..titled("short origin")
                },
                "origin.ref",
            ),
        ] {
            let error = run(&test, |unit| create(unit, &input)).unwrap_err();
            let AppError::Domain(DomainError::ValidationFailed(issues)) = error else {
                panic!(
                    "{}: expected a validation failure, got {error:?}",
                    input.title
                );
            };
            assert_eq!(issues[0].path, path, "{}", input.title);
        }
        let page = test
            .app
            .read(|unit| list(unit, &TaskFilter::default(), &PageQuery::default()))
            .unwrap();
        assert!(page.items.is_empty());
    }

    #[test]
    fn a_patch_switches_the_kind_of_due_and_checks_the_kept_reminder() {
        let test = TestApp::new();
        let task = run(&test, |unit| {
            create(
                unit,
                &TaskCreate {
                    reminder_minutes: Some(10),
                    ..timed("draft", "2026-11-20T09:00:00Z")
                },
            )
        })
        .unwrap();

        // A kept 10-minute reminder does not fit an all-day due.
        let to_all_day = TaskPatch {
            due_date: Some(Some("2026-11-21".into())),
            ..TaskPatch::default()
        };
        let refused = run(&test, |unit| update(unit, &task.id, &to_all_day, v(1)));
        assert_eq!(code(&refused.unwrap_err()), ProblemCode::ValidationFailed);
        assert_eq!(
            test.app.read(|unit| get(unit, &task.id)).unwrap(),
            Some(task.clone()),
            "a refused patch changes nothing"
        );

        let switched = run(&test, |unit| {
            update(
                unit,
                &task.id,
                &TaskPatch {
                    reminder_minutes: Some(Some(1440)),
                    ..to_all_day.clone()
                },
                v(1),
            )
        })
        .unwrap();
        assert!(switched.due_all_day);
        assert_eq!(switched.due_at, Some(at("2026-11-21T15:00:00Z")));
        assert_eq!(switched.reminder_minutes, reminder(1440));
        assert_eq!(switched.version, v(2));

        let back = run(&test, |unit| {
            update(
                unit,
                &switched.id,
                &TaskPatch {
                    due_at: Some(Some("2026-11-22T10:00:00+09:00".into())),
                    ..TaskPatch::default()
                },
                v(2),
            )
        })
        .unwrap();
        assert!(!back.due_all_day);
        assert_eq!(back.due_at, Some(at("2026-11-22T01:00:00Z")));
        assert_eq!(
            back.reminder_minutes,
            reminder(1440),
            "1440 fits both kinds"
        );

        // A patch that leaves the due alone keeps its kind.
        let renamed = run(&test, |unit| {
            update(unit, &back.id, &patch_title("final"), v(3))
        })
        .unwrap();
        assert_eq!(
            (renamed.due_at, renamed.due_all_day),
            (back.due_at, back.due_all_day)
        );
    }

    #[test]
    fn clearing_the_due_clears_its_reminder_but_a_new_reminder_needs_a_due() {
        let test = TestApp::new();
        let task = run(&test, |unit| {
            create(
                unit,
                &TaskCreate {
                    reminder_minutes: Some(0),
                    ..all_day("due", "2026-11-20")
                },
            )
        })
        .unwrap();
        let both = run(&test, |unit| {
            update(
                unit,
                &task.id,
                &TaskPatch {
                    due_date: Some(None),
                    reminder_minutes: Some(Some(10)),
                    ..TaskPatch::default()
                },
                v(1),
            )
        });
        assert_eq!(code(&both.unwrap_err()), ProblemCode::ValidationFailed);

        let cleared = run(&test, |unit| {
            update(
                unit,
                &task.id,
                &TaskPatch {
                    due_at: Some(None),
                    ..TaskPatch::default()
                },
                v(1),
            )
        })
        .unwrap();
        assert_eq!(
            (
                cleared.due_at,
                cleared.due_all_day,
                cleared.reminder_minutes
            ),
            (None, false, None)
        );
        let no_due = run(&test, |unit| {
            update(
                unit,
                &task.id,
                &TaskPatch {
                    reminder_minutes: Some(Some(0)),
                    ..TaskPatch::default()
                },
                v(2),
            )
        });
        assert_eq!(code(&no_due.unwrap_err()), ProblemCode::ValidationFailed);
    }

    #[test]
    fn origins_are_set_and_cleared_by_patch_and_kept_by_complete_and_delete() {
        let test = TestApp::new();
        let task = run(&test, |unit| {
            create(
                unit,
                &TaskCreate {
                    origin: Some(notice("7")),
                    ..titled("from a notice")
                },
            )
        })
        .unwrap();
        let other = run(&test, |unit| {
            create(
                unit,
                &TaskCreate {
                    origin: Some(notice("8")),
                    ..titled("from another")
                },
            )
        })
        .unwrap();
        let found = test
            .app
            .read(|unit| list_by_origin(unit, &notice("7")))
            .unwrap();
        assert_eq!(titles(found), ["from a notice"]);

        let done = run(&test, |unit| complete(unit, &task.id, v(1))).unwrap();
        assert_eq!(done.origin, Some(notice("7")));
        // A permanent delete of the notice clears the link through a patch,
        // so the task gets a new version (D12).
        let unlinked = run(&test, |unit| {
            update(
                unit,
                &task.id,
                &TaskPatch {
                    origin: Some(None),
                    ..TaskPatch::default()
                },
                v(2),
            )
        })
        .unwrap();
        assert_eq!((unlinked.origin, unlinked.version), (None, v(3)));
        assert!(
            test.app
                .read(|unit| list_by_origin(unit, &notice("7")))
                .unwrap()
                .is_empty()
        );
        run(&test, |unit| delete(unit, &other.id, v(1))).unwrap();
        assert!(
            test.app
                .read(|unit| list_by_origin(unit, &notice("8")))
                .unwrap()
                .is_empty(),
            "a deleted task is not listed"
        );
    }

    #[test]
    fn the_calendar_lists_tasks_by_local_day_all_day_ones_first() {
        let test = TestApp::new();
        for input in [
            timed("20 late", "2026-11-20T23:30:00+09:00"),
            all_day("20 all day", "2026-11-20"),
            timed("20 early", "2026-11-20T00:00:00+09:00"),
            timed("21 midnight", "2026-11-21T00:00:00+09:00"),
            all_day("21 all day", "2026-11-21"),
            timed("19 late", "2026-11-19T23:59:00+09:00"),
            all_day("22 all day", "2026-11-22"),
            titled("undated"),
        ] {
            run(&test, |unit| create(unit, &input)).unwrap();
        }
        let done = run(&test, |unit| {
            create(unit, &all_day("20 done", "2026-11-20"))
        })
        .unwrap();
        run(&test, |unit| complete(unit, &done.id, v(1))).unwrap();
        let gone = run(&test, |unit| {
            create(unit, &all_day("20 gone", "2026-11-20"))
        })
        .unwrap();
        run(&test, |unit| delete(unit, &gone.id, v(1))).unwrap();

        let listed = test
            .app
            .read(|unit| list_due_between(unit, date("2026-11-20"), date("2026-11-21")))
            .unwrap();
        assert_eq!(
            titles(listed),
            [
                "20 all day",
                "20 done",
                "20 early",
                "20 late",
                "21 all day",
                "21 midnight"
            ]
        );
        let one_day = test
            .app
            .read(|unit| list_due_between(unit, date("2026-11-19"), date("2026-11-19")))
            .unwrap();
        assert_eq!(titles(one_day), ["19 late"]);
    }

    #[test]
    fn a_calendar_range_runs_forward_and_has_a_limit() {
        let test = TestApp::new();
        let backwards = test
            .app
            .read(|unit| list_due_between(unit, date("2026-11-21"), date("2026-11-20")));
        assert_eq!(code(&backwards.unwrap_err()), ProblemCode::ValidationFailed);
        let year = test
            .app
            .read(|unit| list_due_between(unit, date("2026-01-01"), date("2026-12-31")));
        assert!(year.unwrap().is_empty(), "365 days are allowed");
        let leap_year = test
            .app
            .read(|unit| list_due_between(unit, date("2028-01-01"), date("2028-12-31")));
        assert!(leap_year.unwrap().is_empty(), "366 days are allowed");
        let too_long = test
            .app
            .read(|unit| list_due_between(unit, date("2026-01-01"), date("2027-01-02")));
        assert_eq!(code(&too_long.unwrap_err()), ProblemCode::ValidationFailed);
        let before_1970 = test
            .app
            .read(|unit| list_due_between(unit, date("1969-12-31"), date("1970-01-02")));
        assert_eq!(
            code(&before_1970.unwrap_err()),
            ProblemCode::ValidationFailed
        );
    }

    #[test]
    fn open_tasks_are_ordered_by_due_and_can_stop_at_a_local_day() {
        let test = TestApp::new();
        for input in [
            titled("undated first made"),
            timed("tomorrow 9", "2026-11-14T09:00:00+09:00"),
            all_day("today all day", "2026-11-13"),
            timed("overdue", "2026-11-12T18:00:00+09:00"),
            timed("today 23:59", "2026-11-13T23:59:00+09:00"),
            all_day("tomorrow all day", "2026-11-14"),
            titled("undated last made"),
        ] {
            run(&test, |unit| create(unit, &input)).unwrap();
        }
        let done = run(&test, |unit| {
            create(unit, &timed("done", "2026-11-13T10:00:00Z"))
        })
        .unwrap();
        run(&test, |unit| complete(unit, &done.id, v(1))).unwrap();

        let all = test.app.read(|unit| list_open(unit, None)).unwrap();
        assert_eq!(
            titles(all),
            [
                "overdue",
                "today all day",
                "today 23:59",
                "tomorrow all day",
                "tomorrow 9",
                "undated first made",
                "undated last made"
            ]
        );
        // "Today" is 2026-11-13 in Seoul at the test clock's start.
        let now = ohmydate_domain::Clock::now(test.clock.as_ref());
        let today = zone(&test).date_of(now).unwrap();
        assert_eq!(today, date("2026-11-13"));
        let through_today = test.app.read(|unit| list_open(unit, Some(today))).unwrap();
        assert_eq!(
            titles(through_today),
            ["overdue", "today all day", "today 23:59"]
        );
        let out_of_range = test
            .app
            .read(|unit| list_open(unit, Some(date("9999-12-31"))));
        assert_eq!(
            code(&out_of_range.unwrap_err()),
            ProblemCode::ValidationFailed
        );
    }
}
