import type { Page } from '@playwright/test';
import type { PlannerAvailability, PlannerError, PlannerEstimateMethod, PlannerTask, PlannerTaskEstimate } from '../../src/lib/types';

// The mocked `planner_*` commands. `mockDesktop` (fixture.ts) hands every
// `planner_*` invoke to the `window.__plannerFixture` this installs, with the
// live extension list, so a test calls both:
//   await mockDesktop(page, { extensions: { planner: true } });
//   await mockPlanner(page, { tasks: [plannerTask({ title: '보고서' })] });
// It mirrors src-tauri/src/planner (commands.rs, error.rs): versions, the
// Korean error object `{ code, message, issues }`, and writes refused while the
// `planner` extension is off. The owner's zone is Asia/Seoul (UTC+9, no DST).

export interface PlannerFixtureOptions {
  /** The tasks the backend starts with, oldest first. */
  tasks?: PlannerTask[];
  /** The hours the backend starts with; a new profile's defaults otherwise. */
  availability?: PlannerAvailability;
  /** One error per command, thrown on its next call only (then it works again). */
  failNext?: Record<string, PlannerError>;
  /** Milliseconds every planner command waits before answering. */
  delay?: number;
}

/** The Inbox every new profile has. */
export const PLANNER_INBOX = '01937000-0000-7000-8000-000000000001';

/** A task as the backend returns it; ids and times are fixed unless given. */
export function plannerTask(overrides: Partial<PlannerTask> = {}): PlannerTask {
  return {
    id: '01937000-0000-7000-8000-0000000000a1', project_id: PLANNER_INBOX, title: '보고서', description: null, status: 'todo',
    due_at: null, due_all_day: false, due_date: null, reminder_minutes: null, origin: null, document_id: null, splittable: false, session: null,
    priority: 2, depends_on: [], estimate: null, version: 1, created_at: '2026-11-13T12:00:00.000Z', updated_at: '2026-11-13T12:00:00.000Z', ...overrides,
  };
}

/**
 * A task's `estimate`: the base the user (`personal`) or an approval gave, and
 * the current estimate plans read, which is the base unless `current` gives
 * what learning made of it.
 */
export function plannerEstimate(base: { p50: number; p90: number; method?: PlannerEstimateMethod; confidence?: number }, current?: { p50: number; p90: number }): PlannerTaskEstimate {
  const value = { p50_minutes: base.p50, p90_minutes: base.p90, method: base.method ?? 'personal', confidence: base.confidence ?? 0.5 };
  return current ? { p50_minutes: current.p50, p90_minutes: current.p90, method: 'personal', confidence: 0.6, base: value } : { ...value, base: { ...value } };
}

/** A new profile's hours: no windows, the core's default limits. */
export function plannerAvailability(overrides: Partial<PlannerAvailability> = {}): PlannerAvailability {
  return {
    version: 1, time_zone: 'Asia/Seoul', rules: [], exceptions: [],
    prefs: { max_daily_focus_min: 240, break_after_min: 60, break_min: 15, day_start_local: '08:00', day_end_local: '18:00', risk_level: 'p50' },
    ...overrides,
  };
}

export async function mockPlanner(page: Page, options: PlannerFixtureOptions = {}) {
  const initial = { tasks: options.tasks ?? [], availability: options.availability ?? plannerAvailability() };
  await page.addInitScript(({ options, initial }: { options: PlannerFixtureOptions; initial: { tasks: PlannerTask[]; availability: PlannerAvailability } }) => {
    const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value));
    const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
    const failNext = { ...(options.failNext ?? {}) };
    const failTimes: Record<string, number> = {};
    let tasks = copy(initial.tasks).map((task) => ({ ...task, deleted: false }));
    let availability = copy(initial.availability);
    let sequence = tasks.length;
    let clock = Date.parse('2026-11-13T12:00:00.000Z') + tasks.length * 1000;
    const now = () => new Date(clock += 1000).toISOString();
    const nextId = () => `01937000-0000-7000-8000-${(0xb00 + ++sequence).toString(16).padStart(12, '0')}`;

    const error = (code: string, message: string, issues: { path: string; message: string }[] = []) => ({ code, message, issues });
    const invalid = (path: string, message: string) => error('validation_failed', message, [{ path, message }]);
    const STALE = '그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.';
    const MISSING = '할 일을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.';
    const live = (id: string) => tasks.find((task) => task.id === id && !task.deleted);
    // A notice origin names its document while the notice is kept (`notices`), as the store resolves it.
    const documentOf = (origin: PlannerTask['origin']) => origin?.kind === 'notice'
      ? (options.notices ?? []).find((notice) => notice.source_id === origin.reference[0] && notice.external_id === origin.reference[1])?.document_id ?? null
      : null;
    const view = ({ deleted: _, ...task }: (typeof tasks)[number]) => copy({ ...task, document_id: documentOf(task.origin) });
    // An all-day due is the start of the next day in Seoul: 15:00 UTC of the day itself.
    const allDay = (date: string) => `${date}T15:00:00.000Z`;
    const fieldsOf = (input: any, current: Partial<PlannerTask> | null) => {
      const next: any = { ...(current ?? {}) };
      if ('title' in input) {
        if (!String(input.title).trim()) throw invalid('title', '제목을 입력해 주세요.');
        if (input.title.length > 200) throw invalid('title', '제목은 200자까지 쓸 수 있습니다.');
        next.title = input.title;
      }
      for (const key of ['project_id', 'description', 'status', 'origin', 'splittable', 'session', 'priority', 'depends_on']) {
        if (key in input) next[key] = input[key];
      }
      if ('priority' in input && !(Number.isInteger(input.priority) && input.priority >= 1 && input.priority <= 4)) {
        throw invalid('priority', '우선순위는 1에서 4 사이로 골라 주세요.');
      }
      if (input.session) {
        for (const end of ['min_minutes', 'max_minutes']) {
          const minutes = input.session[end];
          if (!Number.isInteger(minutes) || minutes < 1 || minutes > 1440) throw invalid(`session.${end}`, '한 번에 작업할 시간은 1분에서 1,440분 사이로 정해 주세요.');
        }
        if (input.session.min_minutes > input.session.max_minutes) throw invalid('session', '한 번에 작업할 최소 시간이 최대 시간보다 길 수 없습니다.');
      }
      // Repeated ids keep their first place, as the core's dedupe does.
      if (input.depends_on) next.depends_on = [...new Set<string>(input.depends_on)];
      const setsAt = input.due_at !== undefined && input.due_at !== null;
      const setsDate = input.due_date !== undefined && input.due_date !== null;
      if (setsAt && setsDate) throw invalid('due_date', '마감은 날짜나 시각 가운데 하나로만 정해 주세요.');
      if (setsAt) Object.assign(next, { due_at: new Date(input.due_at).toISOString(), due_all_day: false, due_date: null });
      else if (setsDate) Object.assign(next, { due_at: allDay(input.due_date), due_all_day: true, due_date: input.due_date });
      else if (input.due_at === null || input.due_date === null) Object.assign(next, { due_at: null, due_all_day: false, due_date: null, reminder_minutes: null });
      if ('reminder_minutes' in input) next.reminder_minutes = input.reminder_minutes;
      if (next.reminder_minutes !== null && next.reminder_minutes !== undefined) {
        if (!next.due_at) throw invalid('reminder_minutes', '알림은 마감을 정한 뒤에 고를 수 있습니다.');
        if (next.due_all_day && ![0, 1440].includes(next.reminder_minutes)) {
          throw invalid('reminder_minutes', '날짜만 정한 마감의 알림은 당일이나 하루 전만 고를 수 있습니다.');
        }
      }
      return next;
    };
    // Like tasks::require_live before require_version: a deleted task is missing whatever the version.
    const versioned = (id: string, expected: number) => {
      const task = tasks.find((item) => item.id === id);
      if (!task || task.deleted) throw error('not_found', MISSING);
      if (task.version !== expected) throw error('version_conflict', STALE);
      return task;
    };
    // Like tasks::check_dependencies: each task waited for is live, and no task ends up waiting for itself.
    const checkDependencies = (id: string, dependsOn: string[]) => {
      for (const dependency of dependsOn) {
        if (dependency !== id && !live(dependency)) throw error('not_found', MISSING);
      }
      const edges = new Map<string, string[]>(tasks.filter((task) => !task.deleted && task.id !== id).map((task) => [task.id, task.depends_on]));
      edges.set(id, dependsOn);
      const reaches = (from: string, seen: Set<string>): boolean => (edges.get(from) ?? []).some((next) => next === id || (!seen.has(next) && (seen.add(next), reaches(next, seen))));
      if (reaches(id, new Set())) throw error('dependency_cycle', '할 일끼리 서로를 기다리게 됩니다. 먼저 할 일을 다시 골라 주세요.');
    };
    const writes = new Set(['planner_create_task', 'planner_update_task', 'planner_complete_task', 'planner_delete_task', 'planner_put_availability', 'planner_set_task_estimate']);
    // Minutes up to the five-minute grid, as grid_minutes does.
    const grid = (minutes: number) => minutes <= 5 ? 5 : Math.min(100_000, Math.ceil(minutes / 5 - 1e-9) * 5);

    (window as any).__plannerFixture = {
      state: () => ({ tasks: tasks.filter((task) => !task.deleted).map(view), availability: copy(availability) }),
      // Another device or screen changed the hours: the version moves on.
      changeAvailability: (changes: Partial<PlannerAvailability>) => {
        availability = copy({ ...availability, ...changes, version: availability.version + 1 });
      },
      // The next `times` calls of `command` fail with `failure`, for failures after the page loaded.
      failNext: (command: string, failure: PlannerError, times: number) => {
        failNext[command] = failure;
        failTimes[command] = times;
      },
      // A reset of learning (the estimation mock): every current estimate goes back to its base, versions stay.
      restoreBaseEstimates: () => {
        for (const task of tasks) if (task.estimate) task.estimate = { ...copy(task.estimate.base), base: copy(task.estimate.base) };
      },
      // Another device or screen changed a task: its version moves on; `deleted` removes it.
      changeTask: (id: string, changes: Partial<PlannerTask> & { deleted?: boolean }) => {
        const task = tasks.find((item) => item.id === id);
        if (task) Object.assign(task, copy(changes), { version: task.version + 1, updated_at: now() });
      },
      invoke: async (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => {
        if (options.delay) await wait(options.delay);
        const failure = failNext[command];
        if (failure) {
          failTimes[command] = (failTimes[command] ?? 1) - 1;
          if (failTimes[command] <= 0) {
            delete failNext[command];
            delete failTimes[command];
          }
          throw copy(failure);
        }
        if (writes.has(command) && !extensions.some((extension) => extension.id === 'planner' && extension.enabled)) {
          throw error('forbidden', '계획 확장 기능이 꺼져 있습니다.');
        }
        switch (command) {
          case 'planner_list_tasks': {
            const query = args.query ?? {};
            const limit = query.limit ?? 20;
            if (!Number.isInteger(limit) || limit < 1 || limit > 100) throw invalid('limit', '목록을 이어서 불러오지 못했습니다. 처음부터 다시 불러와 주세요.');
            const matching = tasks.filter((task) => !task.deleted && (!query.project_id || task.project_id === query.project_id)
              && (!query.status || task.status === query.status));
            const start = query.cursor ? Number(query.cursor) : 0;
            const items = matching.slice(start, start + limit).map(view);
            return { items, next_cursor: start + limit < matching.length ? String(start + limit) : null };
          }
          case 'planner_create_task': {
            const at = now();
            const fields = fieldsOf(args.task, { project_id: '01937000-0000-7000-8000-000000000001', description: null, status: 'todo', due_at: null, due_all_day: false,
              due_date: null, reminder_minutes: null, origin: null, splittable: false, session: null, priority: 2, depends_on: [], estimate: null });
            const task = { ...fields, id: nextId(), version: 1, created_at: at, updated_at: at, deleted: false };
            checkDependencies(task.id, task.depends_on);
            tasks.push(task);
            return view(task);
          }
          case 'planner_update_task': {
            const task = versioned(args.id, args.expectedVersion);
            const fields = fieldsOf(args.patch, task);
            checkDependencies(task.id, fields.depends_on);
            Object.assign(task, fields, { version: task.version + 1, updated_at: now() });
            return view(task);
          }
          case 'planner_complete_task': {
            const task = versioned(args.id, args.expectedVersion);
            if (task.status !== 'done') Object.assign(task, { status: 'done', version: task.version + 1, updated_at: now() });
            return view(task);
          }
          case 'planner_delete_task': {
            const task = versioned(args.id, args.expectedVersion);
            const at = now();
            for (const other of tasks) {
              if (!other.deleted && other.depends_on.includes(task.id)) {
                Object.assign(other, { depends_on: other.depends_on.filter((id) => id !== task.id), version: other.version + 1, updated_at: at });
              }
            }
            Object.assign(task, { deleted: true, version: task.version + 1, updated_at: at });
            return null;
          }
          // Mirrors tasks::list_open: not done, by local due day (all-day first) and time, undated last.
          case 'planner_list_open_tasks': {
            const through: string | null = args.dueThrough ?? null;
            const parsed = through === null ? NaN : Date.parse(`${through}T00:00:00Z`);
            const valid = through === null || (/^\d{4}-\d{2}-\d{2}$/.test(through) && !Number.isNaN(parsed) && new Date(parsed).toISOString().startsWith(through));
            if (!valid) throw invalid('due_through', '날짜를 확인해 주세요.');
            const day = (task: (typeof tasks)[number]) => task.due_at === null ? null
              : task.due_all_day ? task.due_date : new Date(Date.parse(task.due_at) + 9 * 3_600_000).toISOString().slice(0, 10);
            return tasks.map((task, index) => ({ task, index, day: day(task) }))
              .filter(({ task, day }) => !task.deleted && task.status !== 'done' && (through === null || (day !== null && day <= through)))
              .sort((a, b) => Number(a.day === null) - Number(b.day === null) || (a.day ?? '').localeCompare(b.day ?? '')
                || Number(!a.task.due_all_day) - Number(!b.task.due_all_day) || (a.task.due_at ?? '').localeCompare(b.task.due_at ?? '') || a.index - b.index)
              .map(({ task }) => view(task));
          }
          // estimation::set_task_estimate: the numbers (422), the live task (404), its version (412), which stays.
          // The stated numbers become the base on the grid, `personal` at 0.5, and the current estimate (the mock
          // learns nothing); stating the latest personal base again changes nothing.
          case 'planner_set_task_estimate': {
            const input = args.estimate ?? {};
            const p50 = input.p50_minutes;
            const p90 = input.p90_minutes ?? null;
            if (!Number.isInteger(p50) || p50 < 1 || p50 > 100_000) throw invalid('/p50_minutes', '예상 시간은 1분에서 100,000분 사이로 정해 주세요.');
            if (p90 !== null && (!Number.isInteger(p90) || p90 < p50 || p90 > 100_000)) {
              throw invalid('/p90_minutes', '넉넉하게 잡은 시간은 예상 시간 이상, 100,000분 이하로 정해 주세요.');
            }
            const task = versioned(args.id, args.expectedVersion);
            const usual = grid(p50);
            const stated = { p50_minutes: usual, p90_minutes: Math.max(usual, grid(p90 ?? p50 * Math.exp(1.2815515655446004 * 0.6))), method: 'personal' as const, confidence: 0.5 };
            const held = task.estimate?.base;
            if (!(held?.method === 'personal' && held.p50_minutes === stated.p50_minutes && held.p90_minutes === stated.p90_minutes)) {
              task.estimate = { ...stated, base: { ...stated } };
            }
            return view(task);
          }
          case 'planner_get_availability': return copy(availability);
          case 'planner_put_availability': {
            if (availability.version !== args.expectedVersion) {
              throw error('availability_changed', '그사이 가용 시간이 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.');
            }
            const put = args.availability;
            put.rules.forEach((rule: { start_local: string; end_local: string }, index: number) => {
              if (rule.end_local <= rule.start_local) throw invalid(`/rules/${index}/end_local`, '끝나는 시각은 시작 시각보다 늦어야 합니다.');
            });
            put.exceptions.forEach((exception: { kind: string; start_local: string | null; end_local: string | null }, index: number) => {
              if (exception.kind === 'extra' && (exception.start_local === null || exception.end_local === null)) {
                throw invalid(`/exceptions/${index}/start_local`, '일하는 날을 더할 때는 시작과 끝 시각이 필요합니다.');
              }
              if (exception.start_local !== null && exception.end_local !== null && exception.end_local <= exception.start_local) {
                throw invalid(`/exceptions/${index}/end_local`, '끝나는 시각은 시작 시각보다 늦어야 합니다.');
              }
            });
            // A read orders windows by weekday and start, exceptions by date.
            const rules = [...put.rules].sort((a, b) => a.weekday - b.weekday || a.start_local.localeCompare(b.start_local));
            const exceptions = [...put.exceptions].map((exception) => ({ start_local: null, end_local: null, ...exception }))
              .sort((a, b) => a.date.localeCompare(b.date));
            availability = copy({ ...put, rules, exceptions, version: availability.version + 1 });
            return copy(availability);
          }
          default: throw `테스트에서 예상하지 않은 명령: ${command}`;
        }
      },
    };
  }, { options, initial });
  await mockPlannerIntake(page, options);
  await mockPlannerPlans(page, options);
  await mockPlannerFocus(page, options);
  await mockPlannerProposals(page, options);
  await mockPlannerReminders(page, options);
  await mockPlannerProjects(page, options);
  await mockPlannerCommitments(page, options);
  await mockPlannerNotes(page, options);
  await mockPlannerEstimation(page, options);
  await mockPlannerCapture(page, options);
  await mockPlannerNotice(page, options);
  await mockPlannerTemplates(page, options);
  await mockPlannerReplan(page, options);
  await mockStudiumFocus(page);
  await mockPlannerSemester(page, options);
  await mockPlannerExams(page);
  await mockPlannerOverview(page, options);
}

// ---- 계획 세우기: planner_{start,get,answer,cancel}_intake,
// planner_{get,update,approve}_draft, planner_list_goals and, with the AI
// 도우미, planner_{confirm_intake_type,resume_intake,manual_intake} ----

type PlannerGoal = import('../../src/lib/types').PlannerGoal;
type PlannerIntakeSession = import('../../src/lib/types').PlannerIntakeSession;
type PlannerDraft = import('../../src/lib/types').PlannerDraft;
type PlannerDraftEvidence = import('../../src/lib/types').PlannerDraftEvidence;

/** How the AI 도우미's call of an AI session ends: its draft, a failure (the manual draft), a used-up budget, or a backup or exit (`ai_interrupted`). */
export type PlannerAiOutcome = 'draft' | 'fail' | 'budget' | 'interrupted';

export interface PlannerIntakeAiOptions {
  /** The call waits until releasePlannerAi; otherwise it ends after `delay` ms (0 unless given). */
  hold?: boolean;
  delay?: number;
  /** How each call ends unless releasePlannerAi says otherwise; `draft` unless given. */
  outcome?: PlannerAiOutcome;
  /** The AI's draft; four fixed steps unless given. */
  draft?: Omit<PlannerDraft, 'evidence'>;
  /** What the AI cites: kept only for notes linked to the goal that allow AI, as the backend drops what it did not send. */
  evidence?: PlannerDraftEvidence[];
}

export interface PlannerFixtureOptions {
  /** Goals the backend starts with, each with its tasks' ids; listed newest first. */
  goals?: PlannerGoal[];
  /** The AI 도우미's side of 계획 세우기, used while mockAssistant says it is ready. */
  intakeAi?: PlannerIntakeAiOptions;
}

/** A goal as the backend lists it; the id and time are fixed unless given. */
export function plannerGoal(overrides: Partial<PlannerGoal> = {}): PlannerGoal {
  return {
    id: '01937000-0000-7000-8000-00000000c001', title: '기말 보고서', status: 'active', exam_commitment_id: null, created_at: '2026-11-13T12:00:00.000Z', task_ids: [],
    ...overrides,
  };
}

// Mirrors src-tauri/src/planner (model/intake.rs, commands.rs, intake_ai.rs)
// over the core's intake: the Korean questions, assumptions and draft, two
// rounds at most, versions and the Korean errors. It wraps the invoke
// mockPlanner installs. An approval makes its tasks through the mocked task
// creation, so they join the task list; that creation's delay and failNext
// apply to it too. A session is an AI one when mockAssistant's status is ready
// as it starts (else manual, `llm_unavailable`). Detection scores the
// templates of the template mock (detection.rs: a similar one waits in
// `type_detection`); a confirmed template's steps are the manual draft
// (DECISIONS D30). An AI session that reaches `decomposition` holds its
// command while the AI "works" (`intakeAi`): the session reads as
// `ai_waiting`, planner_manual_intake and planner_cancel_intake stop the call
// (the waiting command then answers with the session the stopped call left),
// and a read finds a waiting session without a call `ai_interrupted`.
async function mockPlannerIntake(page: Page, options: PlannerFixtureOptions) {
  await page.addInitScript(({ options }: { options: PlannerFixtureOptions }) => {
    const fixture = (window as any).__plannerFixture;
    const base: (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => Promise<any> = fixture.invoke;
    const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value));
    const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
    const failNext = { ...(options.failNext ?? {}) };
    const goals: any[] = copy(options.goals ?? []);
    const sessions: any[] = [];
    let sequence = 0;
    let clock = Date.parse('2026-11-13T12:00:00.000Z');
    const now = () => new Date(clock += 1000).toISOString();
    const nextId = () => `01937000-0000-7000-8000-${(0xd000 + ++sequence).toString(16).padStart(12, '0')}`;

    type Issue = { path: string; message: string };
    const error = (code: string, message: string, issues: Issue[] = []) => ({ code, message, issues });
    const invalid = (issues: Issue[]) => error('validation_failed', issues.length === 1 ? issues[0].message : '입력값을 확인해 주세요.', issues);
    const STALE = '그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.';
    const ILLEGAL = '지금 상태에서는 할 수 없는 작업입니다.';
    const MISSING = '계획 세우기 기록을 찾을 수 없습니다. 처음부터 다시 시작해 주세요.';

    const FIELDS = ['deliverable', 'due_at', 'estimated_scope', 'current_progress', 'availability_confirmed', 'prerequisites', 'priority', 'max_focus_minutes', 'review_needed'];
    const REQUIRED = FIELDS.slice(0, 5);
    const PROMPTS: Record<string, string> = {
      deliverable: '결과물로 무엇을 내야 하나요?', due_at: '마감은 언제인가요?',
      estimated_scope: '일의 크기는 어느 정도인가요? 작음, 보통, 큼 중에서 골라 주세요.', current_progress: '지금까지 얼마나 해 두었나요?',
      availability_confirmed: '이 일에 쓸 시간을 이미 정해 두었나요?', prerequisites: '시작하기 전에 먼저 필요한 것이 있나요?',
      priority: '다른 일과 비교해 얼마나 중요한가요?', max_focus_minutes: '한 번에 최대 몇 분까지 집중할 수 있나요?',
      review_needed: '마감 전에 검토하거나 여유를 둘 단계가 필요한가요?',
    };
    const DEFAULTS: Record<string, string> = {
      deliverable: '결과물 미정(계획 전에 확인)', due_at: '마감 없음', estimated_scope: '넉넉한 추정(P90) 사용', current_progress: '0%',
      availability_confirmed: '확인 안 됨(승인 전에 직접 확인)', prerequisites: '없음', priority: '3', max_focus_minutes: '60분', review_needed: '필요함',
    };
    const LABELS: Record<string, string> = {
      deliverable: '결과물', due_at: '마감', estimated_scope: '일의 크기', current_progress: '진행 정도', availability_confirmed: '쓸 시간 확인',
      prerequisites: '먼저 필요한 것', priority: '우선순위', max_focus_minutes: '최대 집중 시간', review_needed: '검토 단계',
    };
    const FIELD_MESSAGES: Record<string, string> = {
      deliverable: '결과물은 2,000자까지 쓸 수 있습니다.', due_at: '마감 시각을 확인해 주세요.',
      estimated_scope: '일의 크기는 작음, 보통, 큼 가운데 골라 주세요.',
      current_progress: '진행 정도는 0에서 1 사이의 비율이나 100자 안의 글로 적어 주세요.',
      availability_confirmed: '쓸 시간을 정해 두었는지 골라 주세요.',
      prerequisites: '먼저 필요한 것은 2,000자까지, 목록이면 한 줄에 200자씩 20줄까지 쓸 수 있습니다.',
      priority: '우선순위는 1에서 4 사이로 골라 주세요.', max_focus_minutes: '한 번에 집중할 시간은 5분에서 1,440분 사이로 정해 주세요.',
      review_needed: '검토 단계가 필요한지 골라 주세요.',
    };
    const INSTANT = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})$/;
    const isDate = (text: unknown) => {
      if (typeof text !== 'string' || !/^\d{4}-\d{2}-\d{2}$/.test(text)) return false;
      const parsed = Date.parse(`${text}T00:00:00Z`);
      return !Number.isNaN(parsed) && new Date(parsed).toISOString().startsWith(text);
    };
    const wellFormed = (value: unknown) => value === null || typeof value === 'boolean' || (typeof value === 'number' && Number.isFinite(value))
      || (typeof value === 'string' && value.length <= 2000)
      || (Array.isArray(value) && value.length <= 20 && value.every((item) => typeof item === 'string' && item.length <= 200));
    const provided = (value: unknown) => value !== null && value !== undefined
      && (typeof value !== 'string' || value.trim() !== '') && (!Array.isArray(value) || value.length > 0);
    // IntakeInput::set: whether a value fits its field; the input takes it when it does.
    const setField = (input: any, field: string, value: any) => {
      if (!wellFormed(value)) return false;
      const fits = field === 'deliverable' ? typeof value === 'string'
        : field === 'due_at' ? typeof value === 'string' && INSTANT.test(value) && !Number.isNaN(Date.parse(value))
        : field === 'estimated_scope' ? ['small', 'medium', 'large'].includes(value)
        : field === 'current_progress' ? (typeof value === 'number' && value >= 0 && value <= 1) || (typeof value === 'string' && value.length <= 100)
        : field === 'availability_confirmed' || field === 'review_needed' ? typeof value === 'boolean'
        : field === 'priority' ? Number.isInteger(value) && value >= 1 && value <= 4
        : field === 'max_focus_minutes' ? Number.isInteger(value) && value >= 5 && value <= 1440
        : field === 'prerequisites';
      if (!fits) return false;
      if (field === 'due_at') Object.assign(input, { due_at: new Date(value).toISOString(), due_date: null });
      else input[field] = value;
      return true;
    };
    const known = (input: any, field: string) => field === 'due_at' ? input.due_at !== null || input.due_date !== null : provided(input[field]);
    const missing = (input: any, answers: any[]) => REQUIRED.filter((field) => !known(input, field)
      && !answers.some((answer) => answer.question_key === field && (answer.action !== 'answer' || provided(answer.value))));
    // plan_questions: known and answered fields are never asked; skip, idk and
    // answers without a value become assumptions; five questions a round, two rounds.
    const plan = (session: any) => {
      const latest = new Map<string, any>();
      for (const answer of session.answers) latest.set(answer.question_key, answer);
      const resolved = (field: string) => latest.get(field)?.action === 'answer' && provided(latest.get(field).value);
      const assumed = (field: string) => latest.has(field) && latest.get(field).action !== 'answer';
      const pending = FIELDS.filter((field) => !known(session.input, field) && !resolved(field) && !assumed(field));
      const assumptions = [...latest.values()].filter((answer) => answer.action !== 'answer' && !known(session.input, answer.question_key))
        .map((answer) => ({ field: answer.question_key, reason: answer.action, value: DEFAULTS[answer.question_key] }));
      for (const field of pending.filter((field) => latest.has(field))) assumptions.push({ field, reason: 'unanswered', value: DEFAULTS[field] });
      const asked = session.round > 2 ? [] : pending.filter((field) => !latest.has(field)).slice(0, 5);
      return {
        questions: asked.map((field) => ({ field, prompt: PROMPTS[field], required: REQUIRED.includes(field), choices: ['answer', 'skip', 'idk'] })),
        assumptions,
        exhausted: session.round >= 2 && pending.some((field) => !asked.includes(field)),
      };
    };
    // manual_draft: prep → the work itself → review.
    const manualDraft = (session: any, assumptions: { field: string; value: string }[]) => {
      const { title, deliverable, estimated_scope: scope } = session.input;
      const [p50, p90] = scope === 'small' ? [90, 150] : scope === 'large' ? [240, 480] : [180, 300];
      const fixed = (key: string, title: string, deliverable: string, done: string, kind: string, depends_on: string[]) =>
        ({ key, title, deliverable, done_criteria: done, kind, estimate: { p50_minutes: 30, p90_minutes: 60 }, depends_on, splittable: false });
      return {
        steps: [
          fixed('s1', '작업 환경과 자료 준비하기', '필요한 자료를 모으고 작업 환경을 갖춤', '필요한 준비물을 모두 갖춤', 'prep', []),
          {
            key: 's2', title: title.trim().slice(0, 120), deliverable: ((deliverable ?? '').trim() || title.trim()).slice(0, 300),
            done_criteria: '결과물이 요구 사항에 맞는지 확인함', kind: 'work', estimate: { p50_minutes: p50, p90_minutes: p90 }, depends_on: ['s1'],
            splittable: scope !== 'small',
          },
          fixed('s3', '완료 기준에 맞춰 검토하기', '검토를 마친 결과물', '검토 의견을 반영하거나 기록함', 'review', ['s2']),
        ],
        assumptions: assumptions.map((assumption) => `${LABELS[assumption.field]}: ${assumption.value}`),
        questions_remaining: [],
      };
    };
    const DRAFT_STATES = ['decomposition', 'feasibility_check', 'plan_proposals', 'awaiting_approval', 'scheduled'];
    // looks_in_flight: no error, and a type not yet detected or an AI decomposition without its draft.
    const waitingForAi = (session: any) => !session.error
      && ((session.state === 'type_detection' && !session.detected_type) || (session.state === 'decomposition' && !session.manual && !session.draft));
    const view = (session: any) => {
      const round = session.state === 'clarification' ? plan(session) : { questions: [], assumptions: [] };
      return copy({
        ...session, ai_waiting: waitingForAi(session), questions: round.questions, assumptions: round.assumptions,
        draft: DRAFT_STATES.includes(session.state) ? session.draft : null,
      });
    };
    const find = (id: string) => {
      const session = sessions.find((item) => item.id === id);
      if (!session) throw error('not_found', MISSING);
      return session;
    };
    const versioned = (id: string, expected: number) => {
      const session = find(id);
      if (session.version !== expected) throw error('version_conflict', STALE);
      return session;
    };
    const touch = (session: any) => Object.assign(session, { version: session.version + 1, updated_at: now() });
    // approval_order: each time the first step whose dependencies are all placed; null for a loop.
    const order = (steps: any[]) => {
      const remaining = [...steps];
      const placed: string[] = [];
      const ordered: any[] = [];
      while (remaining.length) {
        const index = remaining.findIndex((step) => step.depends_on.every((key: string) => placed.includes(key)));
        if (index < 0) return null;
        const [step] = remaining.splice(index, 1);
        placed.push(step.key);
        ordered.push(step);
      }
      return ordered;
    };
    const STEP_KEY = /^s\d{1,2}$/;
    // check_draft_shape (and the step kind the command reads first).
    const checkShape = (patch: any) => {
      const kinds = (patch.steps ?? []).flatMap((step: any, index: number) => ['prep', 'work', 'review', 'buffer'].includes(step.kind) ? []
        : [{ path: `/steps/${index}/kind`, message: '단계 종류를 확인해 주세요.' }]);
      if (kinds.length) throw invalid(kinds);
      const issues: Issue[] = [];
      if (patch.steps !== undefined) {
        if (patch.steps.length < 1 || patch.steps.length > 12) issues.push({ path: '/steps', message: '단계는 1개에서 12개까지 둘 수 있습니다.' });
        patch.steps.forEach((step: any, index: number) => {
          const at = (part: string) => `/steps/${index}/${part}`;
          if (!STEP_KEY.test(step.key)) issues.push({ path: at('key'), message: '단계 번호는 s와 숫자 한두 자리로 정해 주세요.' });
          if (!step.title.trim()) issues.push({ path: at('title'), message: '단계 제목을 입력해 주세요.' });
          else if (step.title.length > 120) issues.push({ path: at('title'), message: '단계 제목은 120자까지 쓸 수 있습니다.' });
          if (step.deliverable.length > 300) issues.push({ path: at('deliverable'), message: '단계의 결과물은 300자까지 쓸 수 있습니다.' });
          if (step.done_criteria.length > 300) issues.push({ path: at('done_criteria'), message: '완료 기준은 300자까지 쓸 수 있습니다.' });
          const { p50_minutes: p50, p90_minutes: p90 } = step.estimate;
          if (!Number.isInteger(p50) || p50 < 5 || p50 > 2400) issues.push({ path: at('estimate/p50_minutes'), message: '예상 시간은 5분에서 2,400분 사이로 정해 주세요.' });
          if (!Number.isInteger(p90) || p90 < 5 || p90 > 4800) issues.push({ path: at('estimate/p90_minutes'), message: '넉넉하게 잡은 시간은 5분에서 4,800분 사이로 정해 주세요.' });
          step.depends_on.forEach((key: string, position: number) => {
            if (!STEP_KEY.test(key)) issues.push({ path: at(`depends_on/${position}`), message: '먼저 할 단계를 다시 골라 주세요.' });
          });
        });
      }
      (patch.assumptions ?? []).forEach((line: string, index: number) => {
        if (line.length > 200) issues.push({ path: `/assumptions/${index}`, message: '가정은 한 줄에 200자까지 쓸 수 있습니다.' });
      });
      if ((patch.questions_remaining ?? []).length > 5) issues.push({ path: '/questions_remaining', message: '남은 질문은 5개까지 둘 수 있습니다.' });
      (patch.questions_remaining ?? []).forEach((line: string, index: number) => {
        if (line.length > 300) issues.push({ path: `/questions_remaining/${index}`, message: '남은 질문은 300자까지 쓸 수 있습니다.' });
      });
      if (issues.length) throw invalid(issues);
    };
    // validate_decomposition's blocking rules; unknown dependencies are dropped.
    const validate = (draft: any) => {
      const issues: Issue[] = [];
      const keys: string[] = draft.steps.map((step: any) => step.key);
      if (keys.length < 3 || keys.length > 12) issues.push({ path: '/steps', message: '단계는 3개에서 12개 사이로 나눠 주세요.' });
      for (const key of new Set(keys.filter((key, index) => keys.indexOf(key) !== index))) issues.push({ path: key, message: '같은 번호의 단계가 둘 이상 있습니다.' });
      const steps = draft.steps.map((step: any) => {
        if (step.estimate.p50_minutes > 240) issues.push({ path: step.key, message: '한 단계가 240분을 넘지 않게 나눠 주세요.' });
        if (step.estimate.p90_minutes < step.estimate.p50_minutes) {
          issues.push({ path: step.key, message: '넉넉하게 잡은 시간이 보통 걸리는 시간보다 짧을 수 없습니다.' });
        }
        return { ...step, depends_on: step.depends_on.filter((key: string) => keys.includes(key)) };
      });
      if (!steps.some((step: any) => step.kind === 'review' || step.kind === 'buffer')) {
        issues.push({ path: '/steps', message: '마감 전에 검토나 여유 단계를 하나 이상 넣어 주세요.' });
      }
      if (order(steps) === null) issues.push({ path: '/steps', message: '단계끼리 서로를 기다리게 됩니다. 먼저 할 단계를 다시 골라 주세요.' });
      if (issues.length) throw invalid(issues);
      return { ...draft, steps };
    };

    // ---- The AI 도우미 (intake_ai.rs, decomposition) ----
    // Ready when mockAssistant's status is, as Assistant::connect decides.
    const aiReady = () => Boolean((window as any).__assistantFixture?.status?.().ready);
    const ai: PlannerIntakeAiOptions = options.intakeAi ?? {};
    // detection.rs: lowercased tokens of two UTF-16 units or more between runs of what is neither a letter nor a number.
    const tokens = (text: string) => new Set(text.toLowerCase().split(/[^\p{L}\p{N}]+/u).filter((token) => token.length >= 2));
    const jaccard = (left: Set<string>, right: Set<string>) => {
      if (!left.size || !right.size) return 0;
      const shared = [...left].filter((token) => right.has(token)).length;
      return shared / (left.size + right.size - shared);
    };
    const falsePositives: Record<string, number> = {};
    // The template mock's catalog, when it is installed.
    const templatesNow = (): any[] => fixture.templateState?.() ?? [];
    const templateOf = (id: string | null) => (id ? templatesNow().find((template) => template.id === id) ?? null : null);
    // detect: the best template by its name (0.35) and all its text (0.30), the owner (0.25), its source (0.10 or 0.05)
    // less its rejections; `similar` from 0.5, else `new` at one less the best score.
    const detect = (title: string, required: string[]) => {
      const words = tokens(title);
      let best: { id: string; score: number } | null = null;
      for (const template of templatesNow()) {
        const text = [template.name, ...template.steps.flatMap((step: any) => [step.title, step.deliverable, step.done_criteria, step.kind])].join(' ');
        const score = Math.min(1, Math.max(0, 0.35 * jaccard(words, tokens(template.name)) + 0.25 + 0.3 * jaccard(words, tokens(text))
          + 0.1 * (template.source === 'system' ? 1 : 0.5) - 0.15 * Math.min(falsePositives[template.id] ?? 0, 3) / 3));
        if (!best || score > best.score) best = { id: template.id, score };
      }
      return best && best.score >= 0.5
        ? { classification: 'similar', template_id: best.id, confidence: best.score, missing_required: required }
        : { classification: 'new', template_id: null, confidence: 1 - (best?.score ?? 0), missing_required: required };
    };
    // save_manual_draft: the confirmed template's steps while it lives (DECISIONS D30), else the fixed outline.
    const draftOf = (session: any, assumptions: { field: string; value: string }[]) => {
      const template = templateOf(session.template_id);
      const outline = manualDraft(session, assumptions);
      return { ...outline, steps: template?.steps.length ? copy(template.steps) : outline.steps, evidence: null };
    };
    const AI_DRAFT = {
      steps: [
        { key: 's1', title: '자료와 요구 사항 정리하기', deliverable: '참고 자료 목록', done_criteria: '쓸 자료를 모두 모음', kind: 'prep', estimate: { p50_minutes: 45, p90_minutes: 60 }, depends_on: [], splittable: false },
        { key: 's2', title: '초안 쓰기', deliverable: '첫 초안', done_criteria: '모든 항목을 한 번씩 씀', kind: 'work', estimate: { p50_minutes: 120, p90_minutes: 180 }, depends_on: ['s1'], splittable: true },
        { key: 's3', title: '고쳐 쓰기', deliverable: '다듬은 원고', done_criteria: '빠진 근거를 채움', kind: 'work', estimate: { p50_minutes: 60, p90_minutes: 90 }, depends_on: ['s2'], splittable: true },
        { key: 's4', title: '제출 전 검토하기', deliverable: '제출본', done_criteria: '형식과 분량을 확인함', kind: 'review', estimate: { p50_minutes: 30, p90_minutes: 45 }, depends_on: ['s3'], splittable: false },
      ],
      assumptions: [],
      questions_remaining: ['제출 형식을 확인해 주세요.'],
    };
    // What the call could cite: the notes linked to the goal that allow AI (decomposition@v4); null without any (@v3).
    const evidenceOf = (session: any) => {
      const sent = (fixture.noteState?.() ?? []).filter((note: any) => note.llm_allowed
        && note.links.some((link: any) => link.target_kind === 'goal' && link.target_id === session.goal_id));
      return sent.length ? copy((ai.evidence ?? []).filter((item) => sent.some((note: any) => note.id === item.note_id))) : null;
    };
    const BUDGET = '오늘이나 이번 달의 AI 예산을 다 써서 기본 단계 초안을 만들었습니다. 초안을 직접 고치거나 설정 › AI 도우미에서 예산을 늘려 주세요.';
    type Ending = { outcome: PlannerAiOutcome } | { outcome: 'stopped'; left: PlannerIntakeSession };
    // The calls in flight by session id (the run registry).
    const runs = new Map<string, (ending: Ending) => void>();
    // The call of a session that reached `decomposition`; the command waits for it. Success writes the draft
    // without a new version; a failure or a used-up budget the manual draft; a backup or exit `ai_interrupted`.
    async function decompose(session: any) {
      session.draft = null;
      const ending = await new Promise<Ending>((resolve) => {
        runs.set(session.id, resolve);
        if (!ai.hold) setTimeout(() => resolve({ outcome: ai.outcome ?? 'draft' }), ai.delay ?? 0);
      });
      if (runs.get(session.id)) runs.delete(session.id);
      if (ending.outcome === 'stopped') return ending.left;
      if (ending.outcome === 'draft') {
        session.draft = { ...copy(ai.draft ?? AI_DRAFT), evidence: evidenceOf(session) };
        return view(session);
      }
      if (ending.outcome === 'interrupted') {
        session.error = { code: 'ai_interrupted' };
        touch(session);
        return view(session);
      }
      session.draft = draftOf(session, plan(session).assumptions);
      session.manual = true;
      touch(session);
      if (ending.outcome === 'budget') throw error('budget_exceeded', BUDGET);
      return view(session);
    }
    // Runs::cancel: the call stops and its command answers with the session as it is now.
    const stop = (session: any) => {
      const resolve = runs.get(session.id);
      if (!resolve) return false;
      runs.delete(session.id);
      resolve({ outcome: 'stopped', left: view(session) });
      return true;
    };
    // A session that reached `decomposition`: the AI's call, or the manual draft (the session becoming manual).
    const decomposition = (session: any, assumptions: { field: string; value: string }[]) => {
      session.state = 'decomposition';
      if (!session.manual && aiReady()) return decompose(session);
      session.draft = draftOf(session, assumptions);
      if (!session.manual) {
        session.manual = true;
        touch(session);
      }
      return view(session);
    };
    fixture.releaseAi = (outcome?: PlannerAiOutcome) => {
      for (const [id, resolve] of [...runs]) {
        runs.delete(id);
        resolve({ outcome: outcome ?? ai.outcome ?? 'draft' });
      }
    };
    fixture.aiCalls = () => runs.size;

    const commands = new Set(['planner_start_intake', 'planner_get_intake', 'planner_answer_intake', 'planner_cancel_intake',
      'planner_get_draft', 'planner_update_draft', 'planner_approve_draft', 'planner_list_goals',
      'planner_confirm_intake_type', 'planner_resume_intake', 'planner_manual_intake']);
    const writes = new Set(['planner_start_intake', 'planner_answer_intake', 'planner_cancel_intake', 'planner_update_draft', 'planner_approve_draft',
      'planner_confirm_intake_type', 'planner_resume_intake', 'planner_manual_intake']);
    fixture.intakeState = () => copy({ goals, sessions: sessions.map(view) });
    // A goal another command made (시험 준비): it lists and plans like the rest.
    fixture.addGoal = (goal: any) => { goals.push(copy(goal)); };
    fixture.invoke = async (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => {
      if (!commands.has(command)) return base(command, args, extensions);
      if (options.delay) await wait(options.delay);
      const failure = failNext[command];
      if (failure) {
        delete failNext[command];
        throw copy(failure);
      }
      if (writes.has(command) && !extensions.some((extension) => extension.id === 'planner' && extension.enabled)) {
        throw error('forbidden', '계획 확장 기능이 꺼져 있습니다.');
      }
      switch (command) {
        case 'planner_start_intake': {
          const { input: given, goal_id: goalId, origin } = args.intake;
          const input: any = {
            title: given.title, description: given.description ?? null, deliverable: given.deliverable ?? null, due_at: null, due_date: null,
            estimated_scope: null, current_progress: null, availability_confirmed: null, prerequisites: null, priority: null, max_focus_minutes: null,
            review_needed: null,
          };
          const issues: Issue[] = [];
          for (const field of FIELDS.slice(1)) {
            if (given[field] !== undefined && given[field] !== null && !setField(input, field, given[field])) {
              issues.push({ path: `/input/${field}`, message: FIELD_MESSAGES[field] });
            }
          }
          if (given.due_date !== undefined && given.due_date !== null) {
            if (isDate(given.due_date)) input.due_date = given.due_date;
            else issues.push({ path: '/input/due_date', message: '마감 날짜를 확인해 주세요.' });
          }
          const goal = goalId === undefined ? null : goals.find((item) => item.id === goalId);
          if (goal === undefined) issues.push({ path: '/goal_id', message: '고른 목표를 찾을 수 없습니다. 다시 골라 주세요.' });
          if (origin && origin.reference.length !== (origin.kind === 'notice' ? 2 : 3)) {
            issues.push({ path: 'origin.reference', message: '연결된 원문 정보가 올바르지 않습니다.' });
          }
          if (!issues.length) {
            if (!String(input.title).trim()) issues.push({ path: '/input/title', message: '제목을 입력해 주세요.' });
            else if (input.title.length > 200) issues.push({ path: '/input/title', message: '제목은 200자까지 쓸 수 있습니다.' });
            if (input.due_at && input.due_date) issues.push({ path: '/input/due_date', message: '마감은 날짜나 시각 가운데 하나로만 정해 주세요.' });
          }
          if (issues.length) throw invalid(issues);
          const at = now();
          const goalOf = goal ?? { id: nextId(), title: input.title, status: 'active', exam_commitment_id: null, created_at: at, task_ids: [] };
          if (!goal) goals.push(goalOf);
          // An AI session when the AI 도우미 can be used now; detection sends nothing either way.
          const detected = detect(input.title, missing(input, []));
          const assisted = aiReady();
          const session = {
            id: nextId(), goal_id: goalOf.id, state: detected.classification === 'similar' ? 'type_detection' : 'clarification', input, origin: origin ?? null,
            detected_type: detected, template_id: null as string | null,
            round: 1, manual: !assisted, error: assisted ? null : { code: 'llm_unavailable' }, answers: [] as any[], draft: null as any,
            version: 1, created_at: at, updated_at: at,
          };
          sessions.push(session);
          return view(session);
        }
        case 'planner_get_intake': {
          // intake_ai::read: a session waiting for a call no command holds lost it.
          const session = find(args.id);
          if (waitingForAi(session) && !runs.has(session.id)) {
            session.error = { code: 'ai_interrupted' };
            touch(session);
          }
          return view(session);
        }
        case 'planner_answer_intake': {
          const answers: any[] = args.answers;
          if (answers.length < 1 || answers.length > 5) throw invalid([{ path: '/answers', message: '답은 한 번에 1개에서 5개까지 보낼 수 있습니다.' }]);
          const session = versioned(args.id, args.expectedVersion);
          if (session.state !== 'clarification') throw error('illegal_transition', ILLEGAL);
          const shapes = answers.flatMap((answer, index) => !FIELDS.includes(answer.question_key)
            ? [{ path: `/answers/${index}/question_key`, message: '답할 질문을 확인해 주세요.' }]
            : !['answer', 'skip', 'idk'].includes(answer.action) ? [{ path: `/answers/${index}/action`, message: '답하는 방식을 확인해 주세요.' }] : []);
          if (shapes.length) throw invalid(shapes);
          const input = copy(session.input);
          const values = answers.flatMap((answer, index) => {
            const fits = answer.action === 'answer' ? 'value' in answer && setField(input, answer.question_key, answer.value) : !('value' in answer);
            return fits ? [] : [{ path: `/answers/${index}/value`, message: FIELD_MESSAGES[answer.question_key] }];
          });
          if (values.length) throw invalid(values);
          session.input = input;
          session.answers.push(...answers.map((answer) => ({
            question_key: answer.question_key, action: answer.action, value: answer.action === 'answer' ? answer.value : null,
            question_text: PROMPTS[answer.question_key], skipped: answer.action !== 'answer',
          })));
          touch(session);
          const next = plan(session);
          if (missing(session.input, session.answers).length === 0 || next.exhausted) return decomposition(session, next.assumptions);
          session.round = Math.min(session.round + 1, 2);
          return view(session);
        }
        case 'planner_cancel_intake': {
          const session = versioned(args.id, args.expectedVersion);
          if (session.state === 'cancelled' || session.state === 'failed') throw error('illegal_transition', ILLEGAL);
          stop(session);
          session.state = 'cancelled';
          touch(session);
          return view(session);
        }
        case 'planner_manual_intake': {
          // enter_manual_mode: the call stopped first (`ai_cancelled` then), a type to confirm becomes `new`,
          // a decomposition without a draft gets the manual one.
          const session = versioned(args.id, args.expectedVersion);
          if (session.state === 'cancelled' || session.state === 'failed') throw error('illegal_transition', ILLEGAL);
          const stopped = stop(session);
          Object.assign(session, { manual: true, error: stopped ? { code: 'ai_cancelled' } : null });
          if (session.state === 'type_detection') {
            session.state = 'clarification';
            session.detected_type = { classification: 'new', template_id: null, confidence: 1, missing_required: missing(session.input, []) };
          }
          if (session.state === 'decomposition' && !session.draft) session.draft = draftOf(session, plan(session).assumptions);
          touch(session);
          return view(session);
        }
        case 'planner_confirm_intake_type': {
          const confirmation = args.confirmation ?? {};
          if (confirmation.similar === true && !confirmation.template_id) throw invalid([{ path: '/template_id', message: '비슷하다고 한 틀을 골라 주세요.' }]);
          if (confirmation.similar === false && confirmation.template_id !== undefined) {
            throw invalid([{ path: '/template_id', message: '비슷하지 않다고 답할 때는 틀을 고르지 않습니다.' }]);
          }
          const session = versioned(args.id, args.expectedVersion);
          if (session.state !== 'type_detection') throw error('illegal_transition', ILLEGAL);
          const open = missing(session.input, session.answers);
          if (confirmation.similar) {
            if (!templateOf(confirmation.template_id)) throw error('not_found', '고른 틀을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.');
            session.template_id = confirmation.template_id;
          } else {
            // A rejection counts against the proposed template.
            const proposed = session.detected_type?.template_id;
            if (proposed) falsePositives[proposed] = (falsePositives[proposed] ?? 0) + 1;
            session.detected_type = { classification: 'new', template_id: null, confidence: session.detected_type?.confidence ?? 1, missing_required: open };
            session.template_id = null;
          }
          touch(session);
          if (!confirmation.similar || open.length) {
            session.state = 'clarification';
            return view(session);
          }
          return decomposition(session, plan(session).assumptions);
        }
        case 'planner_resume_intake': {
          // resume_session_ai: 다시 시도 of an interrupted AI decomposition (a new call), or a paused interview.
          const session = versioned(args.id, args.expectedVersion);
          if (session.state === 'decomposition' && !session.manual && session.error?.code === 'ai_interrupted' && !session.draft && !runs.has(session.id)) {
            session.error = null;
            touch(session);
            return decomposition(session, plan(session).assumptions);
          }
          if (session.state !== 'needs_input') throw error('illegal_transition', ILLEGAL);
          session.state = 'clarification';
          touch(session);
          return view(session);
        }
        case 'planner_get_draft': {
          const session = find(args.id);
          if (!session.draft) throw error('not_found', '아직 단계 초안이 없습니다. 질문에 먼저 답해 주세요.');
          return copy({ ...session.draft, version: session.version });
        }
        case 'planner_update_draft': {
          checkShape(args.patch);
          const session = versioned(args.id, args.expectedVersion);
          if (session.state !== 'decomposition') throw error('illegal_transition', ILLEGAL);
          session.draft = validate({ ...session.draft, ...copy(args.patch) });
          // The evidence keeps the keys of the steps that remain.
          const keys = session.draft.steps.map((step: any) => step.key);
          if (session.draft.evidence) {
            session.draft.evidence = session.draft.evidence.map((item: any) => ({ ...item, step_keys: item.step_keys.filter((key: string) => keys.includes(key)) }));
          }
          touch(session);
          return copy({ ...session.draft, version: session.version });
        }
        case 'planner_approve_draft': {
          const session = versioned(args.id, args.expectedVersion);
          if (session.state !== 'decomposition') throw error('illegal_transition', ILLEGAL);
          const { input, origin } = session;
          const made: { key: string; task: any }[] = [];
          for (const step of order(session.draft.steps) ?? []) {
            const task = await base('planner_create_task', {
              task: {
                title: step.title,
                description: `목표: ${input.title}\n\n${step.deliverable}\n\n완료 기준: ${step.done_criteria}`,
                ...(input.due_at ? { due_at: input.due_at } : {}),
                ...(input.due_date ? { due_date: input.due_date } : {}),
                ...(origin ? { origin } : {}),
                splittable: step.splittable,
                ...(input.max_focus_minutes ? { session: { min_minutes: Math.min(input.max_focus_minutes, 15), max_minutes: input.max_focus_minutes } } : {}),
                priority: input.priority ?? 3,
                depends_on: step.depends_on.map((key: string) => made.find((item) => item.key === key)!.task.id),
              },
            }, extensions);
            made.push({ key: step.key, task });
          }
          const goal = goals.find((item) => item.id === session.goal_id);
          goal.task_ids.push(...[...made].sort((a, b) => Number(a.key.slice(1)) - Number(b.key.slice(1))).map((item) => item.task.id));
          session.state = 'feasibility_check';
          touch(session);
          return { session: view(session), tasks: made.map((item) => item.task) };
        }
        case 'planner_list_goals': {
          const query = args.query ?? {};
          const limit = query.limit ?? 50;
          if (!Number.isInteger(limit) || limit < 1 || limit > 100) {
            throw invalid([{ path: '/limit', message: '목록을 이어서 불러오지 못했습니다. 처음부터 다시 불러와 주세요.' }]);
          }
          const newest = [...goals].sort((a, b) => b.created_at.localeCompare(a.created_at) || b.id.localeCompare(a.id));
          const start = query.cursor ? Number(query.cursor) : 0;
          return { items: copy(newest.slice(start, start + limit)), next_cursor: start + limit < newest.length ? String(start + limit) : null };
        }
        default: throw `테스트에서 예상하지 않은 명령: ${command}`;
      }
    };
  }, { options });
}

/** What the mocked backend holds of the intake: every goal and session (as planner_get_intake shows it). */
export async function plannerIntakeState(page: Page): Promise<{ goals: PlannerGoal[]; sessions: PlannerIntakeSession[] }> {
  return page.evaluate(() => (window as any).__plannerFixture.intakeState());
}

/** Ends the AI calls the intake mock holds (`intakeAi.hold`): as `outcome` says, else `intakeAi.outcome`, else with the AI's draft. */
export async function releasePlannerAi(page: Page, outcome?: PlannerAiOutcome) {
  await page.evaluate((outcome) => (window as any).__plannerFixture.releaseAi(outcome), outcome);
}

/** How many AI calls the intake mock holds now. */
export async function plannerAiCalls(page: Page): Promise<number> {
  return page.evaluate(() => (window as any).__plannerFixture.aiCalls());
}

/** Changes the hours behind the screen's back, as another device would; their version moves on. */
export async function changePlannerAvailability(page: Page, changes: Partial<PlannerAvailability>) {
  await page.evaluate((changes) => (window as any).__plannerFixture.changeAvailability(changes), changes);
}

/** Makes the next `times` calls of a planner command fail, once the page is already running. */
export async function failPlannerNext(page: Page, command: string, failure: PlannerError, times = 1) {
  await page.evaluate(({ command, failure, times }) => (window as any).__plannerFixture.failNext(command, failure, times), { command, failure, times });
}

/** Changes a task behind the screen's back, as another device would; its version moves on. */
export async function changePlannerTask(page: Page, id: string, changes: Partial<PlannerTask> & { deleted?: boolean }) {
  await page.evaluate(({ id, changes }) => (window as any).__plannerFixture.changeTask(id, changes), { id, changes });
}

/** What the mocked backend holds now (live tasks and the hours). */
export async function plannerState(page: Page): Promise<{ tasks: PlannerTask[]; availability: PlannerAvailability }> {
  return page.evaluate(() => (window as any).__plannerFixture.state());
}

// ---- Plans: planner_{create,get,regenerate}_plan, planner_preview_candidate,
// planner_approve_candidate, planner_list_blocks and planner_set_block_lock ----

type PlannerPlan = import('../../src/lib/types').PlannerPlan;
type PlannerBlock = import('../../src/lib/types').PlannerBlock;

export interface PlannerFixtureOptions {
  /**
   * Minutes a task needs (its estimate at the hours' risk level). Without one
   * here a task's own `estimate` counts (P50, or P90 when the hours' risk level
   * is p90); a task a goal lists (a mocked 계획 세우기 approval made it, without
   * an `estimate`) needs 60; any other task has none, and planning it fails.
   */
  estimates?: Record<string, number>;
  /** Plans the backend starts with, candidates included. */
  plans?: PlannerPlan[];
  /** Approved blocks the backend starts with; \`plan_id\` names the plan in \`plans\` each belongs to. */
  blocks?: (PlannerBlock & { plan_id: string })[];
  /** Notices outside 휴지통 that a task's notice origin resolves to, as its \`document_id\`. */
  notices?: { document_id: number; source_id: string; external_id: string }[];
}

/** An approved block as the backend returns it; ids and times are fixed unless given. */
export function plannerBlock(overrides: Partial<PlannerBlock> = {}): PlannerBlock {
  return {
    id: '01937000-0000-7000-8000-00000000e001', plan_version_id: '01937000-0000-7000-8000-00000000e101',
    task_id: '01937000-0000-7000-8000-0000000000a1', start_at: '2026-11-16T00:00:00.000Z', end_at: '2026-11-16T01:00:00.000Z',
    locked: false, status: 'planned', version: 1, ...overrides,
  };
}

// Mirrors src-tauri/src/planner (model/plan.rs, commands.rs) over a small
// stand-in for the core's scheduler, in the owner's zone (Asia/Seoul, UTC+9):
// tasks in dependency order fill the hours' windows from the horizon's start
// in blocks of at most 90 minutes with 10-minute breaks, within the daily focus
// limit (90 minutes a day for \`balanced\`; \`focus_blocked\` uses focus windows
// when there are any). A candidate that repeats an earlier one is dropped with
// a diversity note. Blocks in force of other plans and this plan's locked
// future blocks take up their time. The validator checks overlaps (H1), the
// hours (H2), dues (H4), the daily limit (H6) and each task's minutes (H7).
// "Now" is the page's clock (Date.now()), so a test that installs page.clock
// controls which blocks have started. Versions, the Korean errors and the
// refusals while the extension is off are the backend's.
async function mockPlannerPlans(page: Page, options: PlannerFixtureOptions) {
  await page.addInitScript(({ options }: { options: PlannerFixtureOptions }) => {
    const fixture = (window as any).__plannerFixture;
    const next: (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => Promise<any> = fixture.invoke;
    const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value));
    const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
    const failNext: Record<string, any> = {};
    const failTimes: Record<string, number> = {};
    const plans: any[] = copy(options.plans ?? []).map((plan: any) => ({ ...plan, deleted: false }));
    const blocks: any[] = copy(options.blocks ?? []);
    const versions: any[] = [];
    let sequence = 0;
    const nextId = () => `01937000-0000-7000-8000-${(0xe000 + ++sequence).toString(16).padStart(12, '0')}`;
    const stamp = () => new Date(Date.now()).toISOString();

    type Issue = { path: string; message: string };
    const error = (code: string, message: string, issues: Issue[] = []) => ({ code, message, issues });
    const invalid = (issues: Issue[]) => error('validation_failed', issues.length === 1 ? issues[0].message : '입력값을 확인해 주세요.', issues);
    const STALE = '그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.';
    const HOURS_CHANGED = '그사이 가용 시간이 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.';
    const PICK = '고른 항목을 찾을 수 없습니다. 다시 골라 주세요.';
    const PLAN_MISSING = '계획을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.';
    const CANDIDATE_MISSING = '고른 일정안이 그사이 다시 만들어졌습니다. 일정안을 다시 불러와 주세요.';
    const BLOCK_MISSING = '블록을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.';
    const VANISHED = '계획에 넣은 할 일이 그사이 삭제되었거나 끝났습니다. 계획을 다시 세워 주세요.';
    const VIOLATED = '일정이 다른 일정이나 시간 조건과 맞지 않습니다. 일정안을 다시 만들어 주세요.';
    const NOT_IN_PLAN = '이 계획에 없는 할 일의 블록입니다. 일정안을 다시 불러와 주세요.';
    const POLICY = '일정 방식은 서로 다른 것으로 1개에서 3개까지 골라 주세요.';
    const LIST = '목록을 이어서 불러오지 못했습니다. 처음부터 다시 불러와 주세요.';
    const POLICIES = ['front_loaded', 'balanced', 'focus_blocked'];
    const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
    const INSTANT = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})$/;
    const MINUTE = 60_000;
    const DAY = 1_440 * MINUTE;
    const GRID = 5 * MINUTE;
    const SEOUL = 540 * MINUTE;
    const iso = (ms: number) => new Date(ms).toISOString();
    const parsed = (text: unknown) => typeof text === 'string' && INSTANT.test(text) ? Date.parse(text) : NaN;
    const localDate = (ms: number) => new Date(ms + SEOUL).toISOString().slice(0, 10);
    const weekday = (date: string) => new Date(`${date}T00:00:00Z`).getUTCDay() || 7;
    const at = (date: string, time: string) => Date.parse(`${date}T00:00:00Z`) - SEOUL + (Number(time.slice(0, 2)) * 60 + Number(time.slice(3, 5))) * MINUTE;
    const minutes = (block: { start_at: string; end_at: string }) => (Date.parse(block.end_at) - Date.parse(block.start_at)) / MINUTE;

    const livePlan = (id: string) => {
      const plan = plans.find((item) => item.id === id && !item.deleted);
      if (!plan) throw error('not_found', PLAN_MISSING);
      return plan;
    };
    const planView = ({ deleted: _, ...plan }: any) => copy(plan);
    const blockView = ({ plan_id: _, ...block }: any) => copy(block);
    const inForce = (block: any) => block.status !== 'superseded' && plans.some((plan) => plan.id === block.plan_id && !plan.deleted);

    // The hours' windows in [from, to): the weekday's rules, none on an off day, an extra day's window added.
    const windows = (availability: any, from: number, to: number) => {
      const out: { start: number; end: number; date: string; kind: string }[] = [];
      for (let day = at(localDate(from), '00:00'); day < to; day += DAY) {
        const date = localDate(day);
        const exception = availability.exceptions.find((item: any) => item.date === date);
        const spans = exception?.kind === 'off' ? [] : availability.rules.filter((rule: any) => rule.weekday === weekday(date))
          .map((rule: any) => ({ start: rule.start_local, end: rule.end_local, kind: rule.kind }));
        if (exception?.kind === 'extra') spans.push({ start: exception.start_local, end: exception.end_local, kind: 'work' });
        for (const span of spans) {
          const start = Math.max(at(date, span.start), from);
          const end = Math.min(at(date, span.end), to);
          if (end > start) out.push({ start, end, date, kind: span.kind });
        }
      }
      return out.sort((a, b) => a.start - b.start);
    };
    // planning::planning_task_set: the scope and what it depends on, without done tasks.
    const planningSet = (scope: any, creating: boolean) => {
      const { tasks } = fixture.state();
      let seeds: string[];
      if (scope.goal_id !== undefined) {
        const goal = fixture.intakeState().goals.find((item: any) => item.id === scope.goal_id);
        if (!goal) throw error('not_found', '목표를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.');
        seeds = goal.task_ids.filter((id: string) => tasks.some((task: any) => task.id === id));
        if (!seeds.length) {
          throw creating ? invalid([{ path: '/scope/goal_id', message: '이 목표에는 계획할 할 일이 없습니다.' }]) : error('illegal_transition', VANISHED);
        }
      } else seeds = scope.task_ids;
      const queue = [...seeds];
      const seen = new Set<string>();
      const set: any[] = [];
      const missing: string[] = [];
      while (queue.length) {
        const id = queue.shift()!;
        if (seen.has(id)) continue;
        seen.add(id);
        const task = tasks.find((item: any) => item.id === id);
        if (!task) { missing.push(id); continue; }
        if (task.status === 'done') continue;
        queue.push(...task.depends_on.filter((dependency: string) => !seen.has(dependency)));
        set.push(task);
      }
      if (missing.length) {
        throw creating ? invalid(missing.map((id) => ({ path: `/scope/${id}`, message: '계획할 할 일을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.' })))
          : error('illegal_transition', VANISHED);
      }
      return set;
    };
    const estimate = (id: string): number | null => {
      if (options.estimates?.[id] !== undefined) return options.estimates[id];
      const { tasks, availability } = fixture.state();
      const own = tasks.find((task: any) => task.id === id)?.estimate;
      if (own) return availability.prefs.risk_level === 'p90' ? own.p90_minutes : own.p50_minutes;
      return fixture.intakeState().goals.some((goal: any) => goal.task_ids.includes(id)) ? 60 : null;
    };
    const requireEstimates = (set: any[]) => {
      const missing = set.find((task) => estimate(task.id) === null);
      if (missing) {
        throw invalid([{ path: `/scope/${missing.id}`, message: '예상 시간이 없는 할 일은 계획할 수 없습니다. 할 일의 수정에서 예상 시간을 넣어 주세요.' }]);
      }
    };
    // Dependencies first, then by due.
    const ordered = (set: any[]) => {
      const byDue = [...set].sort((a, b) => (a.due_at ?? '9999').localeCompare(b.due_at ?? '9999'));
      const placed: any[] = [];
      while (placed.length < byDue.length) {
        const ready = byDue.find((task) => !placed.includes(task)
          && task.depends_on.every((id: string) => !byDue.some((other) => other.id === id) || placed.some((done) => done.id === id)));
        placed.push(ready ?? byDue.find((task) => !placed.includes(task)));
      }
      return placed;
    };
    // The minutes a block of a task held before (locked future blocks of the plan count toward it).
    const lockedOf = (planId: string | null, now: number) => blocks.filter((block) => block.plan_id === planId && inForce(block)
      && block.locked && Date.parse(block.start_at) >= now);
    const busyFor = (planId: string | null, now: number) => blocks.filter((block) => inForce(block)
      && (block.plan_id !== planId || block.locked || Date.parse(block.start_at) < now))
      .map((block) => ({ start: Date.parse(block.start_at), end: Date.parse(block.end_at) }));
    const hash = (text: string) => {
      let out = '';
      for (let round = 0; round < 8; round++) {
        let value = 0x811c9dc5 ^ round;
        for (let index = 0; index < text.length; index++) value = Math.imul(value ^ text.charCodeAt(index), 0x01000193) >>> 0;
        out += value.toString(16).padStart(8, '0');
      }
      return out;
    };

    const generate = (set: any[], horizon: { start: string; end: string }, policies: string[], planId: string | null) => {
      const { availability } = fixture.state();
      const now = Date.now();
      const start = Date.parse(horizon.start);
      const end = Date.parse(horizon.end);
      const slots = windows(availability, start, end);
      const busy = busyFor(planId, now);
      const locked = lockedOf(planId, now);
      const required: Record<string, number> = {};
      for (const task of set) {
        const credit = locked.filter((block) => block.task_id === task.id).reduce((sum, block) => sum + minutes(block), 0);
        required[task.id] = Math.max(0, estimate(task.id)! - credit);
      }
      const requiredMin = Object.values(required).reduce((sum, value) => sum + value, 0);
      const capacity = slots.reduce((sum, slot) => sum + (slot.end - slot.start) / MINUTE, 0);
      const capacityDeficitMin = Math.max(0, requiredMin - capacity);
      const order = ordered(set);
      const inputHash = hash(JSON.stringify({ set: order.map((task) => [task.id, task.due_at, required[task.id]]), availability, horizon, busy }));
      const place = (policy: string) => {
        const pool = policy === 'focus_blocked' && slots.some((slot) => slot.kind === 'focus') ? slots.filter((slot) => slot.kind === 'focus') : slots;
        const cap = policy === 'balanced' ? Math.min(availability.prefs.max_daily_focus_min, 90) : availability.prefs.max_daily_focus_min;
        const free = pool.map((slot) => ({ ...slot, cursor: slot.start }));
        const load: Record<string, number> = {};
        const placed: any[] = [];
        const finished: Record<string, number> = {};
        const short: Record<string, number> = {};
        for (const task of order) {
          let remaining = required[task.id];
          const ready = Math.max(start, ...task.depends_on.map((id: string) => finished[id] ?? start));
          for (const slot of free) {
            if (remaining <= 0) break;
            let cursor = Math.ceil(Math.max(slot.cursor, ready) / GRID) * GRID;
            let used = false;
            while (remaining > 0) {
              const room = Math.floor(Math.min((slot.end - cursor) / MINUTE, cap - (load[slot.date] ?? 0), 90, remaining) / 5) * 5;
              if (room < 5) break;
              const clash = busy.find((other) => other.start < cursor + room * MINUTE && other.end > cursor);
              if (clash) { cursor = Math.ceil(clash.end / GRID) * GRID; continue; }
              placed.push({ task_id: task.id, start_at: iso(cursor), end_at: iso(cursor + room * MINUTE) });
              load[slot.date] = (load[slot.date] ?? 0) + room;
              remaining -= room;
              cursor += (room + 10) * MINUTE;
              used = true;
            }
            if (used) slot.cursor = cursor;
          }
          short[task.id] = remaining;
          const own = placed.filter((block) => block.task_id === task.id);
          finished[task.id] = remaining > 0 ? end : own.length ? Date.parse(own[own.length - 1].end_at) : start;
        }
        placed.sort((a, b) => a.start_at.localeCompare(b.start_at) || a.task_id.localeCompare(b.task_id));
        const placedMin = placed.reduce((sum, block) => sum + minutes(block), 0);
        const deficitMin = Object.values(short).reduce((sum, value) => sum + value, 0);
        const lastEnd = (id: string) => Math.max(start, ...placed.filter((block) => block.task_id === id).map((block) => Date.parse(block.end_at)));
        const late = order.filter((task) => task.due_at !== null && short[task.id] === 0 && lastEnd(task.id) > Date.parse(task.due_at));
        const shorts = order.filter((task) => short[task.id] > 0);
        const feasible = deficitMin === 0 && late.length === 0;
        const dued = order.filter((task) => task.due_at !== null);
        const minSlack = dued.length ? Math.min(...dued.map((task) => (Date.parse(task.due_at) - lastEnd(task.id)) / MINUTE))
          : (end - Math.max(start, ...placed.map((block) => Date.parse(block.end_at)))) / MINUTE;
        const loads = Object.values(load).filter((value) => value > 0);
        const switches = placed.filter((block, index) => index > 0 && placed[index - 1].task_id !== block.task_id
          && localDate(Date.parse(placed[index - 1].start_at)) === localDate(Date.parse(block.start_at))).length;
        return {
          policy, blocks: placed,
          metrics: {
            total_focus_min: placedMin, min_slack_min: minSlack, max_daily_load_min: loads.length ? Math.max(...loads) : 0,
            avg_daily_load_min: loads.length ? placedMin / loads.length : 0, context_switches: switches, changed_blocks: placed.length,
            deficit_min: deficitMin, capacity_deficit_min: capacityDeficitMin, p90_coverage_ratio: requiredMin ? Math.min(1, placedMin / requiredMin) : 1,
          },
          feasible, deficit_min: deficitMin, capacity_deficit_min: capacityDeficitMin,
          explanation_items: [
            { code: 'policy_summary', params: { policy, policyVersion: '1.0.0' } },
            { code: 'placement_summary', params: { blockCount: placed.length, placedMin, requiredMin, retainedCount: 0 } },
            feasible ? { code: 'constraints_satisfied', params: {} } : { code: 'infeasible_summary', params: { violationCount: shorts.length + late.length } },
            ...shorts.map((task) => ({ code: 'h7_deficit', params: { shortMin: short[task.id], taskId: task.id } })),
            ...late.map((task) => ({ code: 'h4_after_due', params: { dueAt: task.due_at, taskId: task.id } })),
            { code: 'unplaced_minutes', params: { deficitMin } },
            { code: 'capacity_deficit', params: { capacityDeficitMin } },
          ],
          diversity_note_items: [] as any[],
          generator_version: 'm3-02.8', input_hash: inputHash,
        };
      };
      const made = policies.map(place);
      const kept = made.filter((candidate, index) => !made.slice(0, index).some((earlier) => JSON.stringify(earlier.blocks) === JSON.stringify(candidate.blocks)));
      if (policies.length > 1) {
        const dropped = made.length - kept.length;
        kept[0].diversity_note_items = dropped
          ? [{ code: 'diversity_dropped', params: { dropped, kept: kept.length, total: made.length } }]
          : [{ code: 'diversity_distinct', params: { total: made.length } }];
      }
      return kept.map((candidate) => ({ id: nextId(), ...candidate }));
    };

    // approvals::preflight (and the task ids the command reads first).
    const preflight = (edits: any[], plan: any, set: any[], prefix: string) => {
      if (edits.length > 5000) throw invalid([{ path: prefix, message: '블록은 5,000개까지 보낼 수 있습니다.' }]);
      const ids = edits.flatMap((block, index) => UUID.test(block.task_id) ? [] : [{ path: `${prefix}/${index}/task_id`, message: NOT_IN_PLAN }]);
      if (ids.length) throw invalid(ids);
      const [from, to] = [Date.parse(plan.horizon.start), Date.parse(plan.horizon.end)];
      edits.forEach((block, index) => {
        const path = `${prefix}/${index}`;
        const [start, end] = [parsed(block.start_at), parsed(block.end_at)];
        const issues: Issue[] = [];
        if (Number.isNaN(start) || Number.isNaN(end)) issues.push({ path, message: '블록 시각을 확인해 주세요.' });
        else if (end <= start) issues.push({ path, message: '블록이 끝나는 시각은 시작 시각보다 늦어야 합니다.' });
        else if (start < from || end > to) issues.push({ path, message: '블록이 계획 기간 밖에 있습니다.' });
        else if (start % MINUTE || end % MINUTE) issues.push({ path, message: '블록 시각은 분 단위로 정해 주세요.' });
        if (!set.some((task) => task.id === block.task_id)) issues.push({ path, message: NOT_IN_PLAN });
        if (issues.length) throw invalid(issues);
      });
      return edits.map((block) => ({ task_id: block.task_id, start_at: iso(Date.parse(block.start_at)), end_at: iso(Date.parse(block.end_at)) }));
    };
    // The validator's findings, rule by rule (H1, H2, H4, H6, H7).
    const audit = (chosen: any[], plan: any, set: any[]) => {
      const { availability } = fixture.state();
      const now = Date.now();
      const found: any[] = [];
      const span = (block: any) => [Date.parse(block.start_at), Date.parse(block.end_at)];
      chosen.forEach((block, index) => {
        const [start, end] = span(block);
        for (const other of chosen.slice(index + 1)) {
          const [otherStart, otherEnd] = span(other);
          if (otherStart < end && otherEnd > start) {
            found.push(other.task_id === block.task_id
              ? { code: 'H1', task_id: null, message_code: 'h1_same_task_overlap', params: { taskId: block.task_id } }
              : { code: 'H1', task_id: null, message_code: 'h1_tasks_overlap', params: { otherTaskId: other.task_id, taskId: block.task_id } });
          }
        }
        if (busyFor(plan.id, now).some((other) => other.start < end && other.end > start)) {
          found.push({ code: 'H1', task_id: null, message_code: 'h1_active_block_overlap', params: {} });
        }
      });
      const slots = windows(availability, Date.parse(plan.horizon.start), Date.parse(plan.horizon.end));
      for (const block of chosen) {
        const [start, end] = span(block);
        if (!slots.some((slot) => slot.start <= start && end <= slot.end)) {
          found.push({ code: 'H2', task_id: block.task_id, message_code: 'h2_outside_availability', params: { endAt: block.end_at, startAt: block.start_at, taskId: block.task_id } });
        }
      }
      for (const task of set) {
        const own = chosen.filter((block) => block.task_id === task.id);
        if (task.due_at !== null && own.some((block) => Date.parse(block.end_at) > Date.parse(task.due_at))) {
          found.push({ code: 'H4', task_id: task.id, message_code: 'h4_after_due', params: { dueAt: task.due_at, taskId: task.id } });
        }
      }
      const daily: Record<string, number> = {};
      for (const block of chosen) daily[localDate(Date.parse(block.start_at))] = (daily[localDate(Date.parse(block.start_at))] ?? 0) + minutes(block);
      for (const [date, total] of Object.entries(daily).sort()) {
        if (total > availability.prefs.max_daily_focus_min) {
          found.push({ code: 'H6', task_id: null, message_code: 'h6_daily_focus_exceeded', params: { date, maxDailyFocusMin: availability.prefs.max_daily_focus_min, totalMin: total } });
        }
      }
      const locked = lockedOf(plan.id, now);
      for (const task of set) {
        const credit = locked.filter((block) => block.task_id === task.id).reduce((sum, block) => sum + minutes(block), 0);
        const needed = Math.max(0, estimate(task.id)! - credit);
        const given = chosen.filter((block) => block.task_id === task.id).reduce((sum, block) => sum + minutes(block), 0);
        if (given < needed) found.push({ code: 'H7', task_id: task.id, message_code: 'h7_deficit', params: { shortMin: needed - given, taskId: task.id } });
        if (given > needed) found.push({ code: 'H7', task_id: task.id, message_code: 'h7_overallocated', params: { excessMin: given - needed, taskId: task.id } });
      }
      return found;
    };
    const candidateOf = (plan: any, id: string) => {
      const candidate = plan.candidates.find((item: any) => item.id === id);
      if (!candidate) throw error('not_found', CANDIDATE_MISSING);
      return candidate;
    };

    const commands = new Set(['planner_create_plan', 'planner_get_plan', 'planner_regenerate_plan', 'planner_preview_candidate',
      'planner_approve_candidate', 'planner_list_blocks', 'planner_set_block_lock']);
    const writes = new Set(['planner_create_plan', 'planner_regenerate_plan', 'planner_approve_candidate', 'planner_set_block_lock']);
    const baseFailNext = fixture.failNext;
    fixture.failNext = (command: string, failure: any, times: number) => {
      if (!commands.has(command)) return baseFailNext(command, failure, times);
      failNext[command] = failure;
      failTimes[command] = times;
    };
    for (const [command, failure] of Object.entries(options.failNext ?? {})) if (commands.has(command)) fixture.failNext(command, failure, 1);
    fixture.planState = () => copy({ plans: plans.filter((plan) => !plan.deleted).map(planView), blocks });
    // The live rows, ids and the hours' windows, for the today proposal mock that writes them.
    fixture.planRows = () => ({ plans, blocks, versions, nextId, windows });
    fixture.invoke = async (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => {
      if (!commands.has(command)) return next(command, args, extensions);
      if (options.delay) await wait(options.delay);
      const failure = failNext[command];
      if (failure) {
        failTimes[command] -= 1;
        if (failTimes[command] <= 0) { delete failNext[command]; delete failTimes[command]; }
        throw copy(failure);
      }
      if (writes.has(command) && !extensions.some((extension) => extension.id === 'planner' && extension.enabled)) {
        throw error('forbidden', '계획 확장 기능이 꺼져 있습니다.');
      }
      switch (command) {
        case 'planner_create_plan': {
          const { scope, horizon, policies } = args.plan;
          const shape: Issue[] = [];
          if ((scope.goal_id === undefined) === (scope.task_ids === undefined)) shape.push({ path: '/scope', message: '계획할 목표나 할 일 가운데 하나만 골라 주세요.' });
          else if (scope.goal_id !== undefined && !UUID.test(scope.goal_id)) shape.push({ path: '/scope/goal_id', message: '고른 목표를 찾을 수 없습니다. 다시 골라 주세요.' });
          else (scope.task_ids ?? []).forEach((id: string, index: number) => {
            if (!UUID.test(id)) shape.push({ path: `/scope/task_ids/${index}`, message: '고른 할 일을 찾을 수 없습니다. 다시 골라 주세요.' });
          });
          (policies ?? []).forEach((policy: string, index: number) => {
            if (!POLICIES.includes(policy)) shape.push({ path: `/policies/${index}`, message: POLICY });
          });
          if (shape.length) throw invalid(shape);
          const request: Issue[] = [];
          if (scope.task_ids && (scope.task_ids.length < 1 || scope.task_ids.length > 100)) {
            request.push({ path: '/scope/task_ids', message: '계획할 할 일은 1개에서 100개까지 고를 수 있습니다.' });
          }
          if (policies && (!policies.length || new Set(policies).size !== policies.length)) request.push({ path: '/policies', message: POLICY });
          if (request.length) throw invalid(request);
          const bound = (path: string, text: string) => {
            const ms = parsed(text);
            if (Number.isNaN(ms)) throw invalid([{ path, message: '계획 기간을 확인해 주세요.' }]);
            if (ms % MINUTE) throw invalid([{ path, message: '계획 기간은 분 단위로 정해 주세요.' }]);
            return ms;
          };
          const start = bound('/horizon/start', horizon.start);
          const end = bound('/horizon/end', horizon.end);
          if (end <= start) throw invalid([{ path: '/horizon/end', message: '계획 기간의 끝은 시작보다 늦어야 합니다.' }]);
          if (end - start > 366 * DAY) throw invalid([{ path: '/horizon/end', message: '계획 기간은 366일까지 정할 수 있습니다.' }]);
          const set = planningSet(scope, true);
          requireEstimates(set);
          const canonical = { start: iso(start), end: iso(end) };
          const { availability } = fixture.state();
          const at = stamp();
          const plan = {
            id: nextId(), scope: copy(scope), status: 'draft', current_version_id: null, availability_version: availability.version,
            horizon: canonical, time_zone: availability.time_zone, candidates: [] as any[], version: 1, created_at: at, updated_at: at, deleted: false,
          };
          plan.candidates = generate(set, canonical, policies ?? POLICIES, plan.id);
          plans.push(plan);
          return planView(plan);
        }
        case 'planner_get_plan': {
          if (!UUID.test(args.id)) throw invalid([{ path: 'plan_id', message: PICK }]);
          return planView(livePlan(args.id));
        }
        case 'planner_regenerate_plan': {
          if (!UUID.test(args.id)) throw invalid([{ path: 'plan_id', message: PICK }]);
          const plan = livePlan(args.id);
          if (plan.version !== args.expectedVersion) throw error('version_conflict', STALE);
          const set = planningSet(plan.scope, false);
          requireEstimates(set);
          const policies = [...new Set<string>(plan.candidates.map((candidate: any) => candidate.policy))];
          const { availability } = fixture.state();
          Object.assign(plan, {
            candidates: generate(set, plan.horizon, policies.length ? policies : POLICIES, plan.id),
            availability_version: availability.version, time_zone: availability.time_zone, version: plan.version + 1, updated_at: stamp(),
          });
          return planView(plan);
        }
        case 'planner_preview_candidate': {
          if (!UUID.test(args.planId)) throw invalid([{ path: 'plan_id', message: PICK }]);
          if (!UUID.test(args.candidateId)) throw invalid([{ path: 'candidate_id', message: PICK }]);
          const plan = livePlan(args.planId);
          if (plan.version !== args.expectedVersion) throw error('version_conflict', STALE);
          const candidate = candidateOf(plan, args.candidateId);
          const set = planningSet(plan.scope, false);
          const violations = audit(preflight(args.blocks, plan, set, '/blocks'), plan, set);
          return { feasible: violations.length === 0, violations, deficit_min: candidate.deficit_min };
        }
        case 'planner_approve_candidate': {
          if (!UUID.test(args.planId)) throw invalid([{ path: 'plan_id', message: PICK }]);
          if (!UUID.test(args.candidateId)) throw invalid([{ path: 'candidate_id', message: PICK }]);
          const plan = livePlan(args.planId);
          const candidate = candidateOf(plan, args.candidateId);
          const set = planningSet(plan.scope, false);
          const edited = args.editedBlocks ?? null;
          const chosen = edited ? preflight(edited, plan, set, '/edited_blocks') : copy(candidate.blocks);
          const { availability } = fixture.state();
          if (availability.version !== args.availabilityVersion) throw error('availability_changed', HOURS_CHANGED);
          if (!edited && chosen.some((block: any) => !set.some((task) => task.id === block.task_id))) throw error('illegal_transition', VANISHED);
          const violations = audit(chosen, plan, set);
          if (violations.length) throw { ...error('constraint_violation', VIOLATED), violations };
          const now = Date.now();
          const at = stamp();
          // A finished block is history whatever its start (DECISIONS D35): it stays.
          for (const block of blocks) {
            if (block.plan_id === plan.id && inForce(block) && block.status !== 'done' && !block.locked && Date.parse(block.start_at) >= now) {
              Object.assign(block, { status: 'superseded', version: block.version + 1 });
            }
          }
          const version = {
            id: nextId(), plan_id: plan.id, seq: versions.filter((item) => item.plan_id === plan.id).length + 1, candidate_id: candidate.id,
            created_by: 'user', availability_version: availability.version, version: 1, created_at: at, blocks: [] as any[],
          };
          for (const block of chosen) {
            const written = { id: nextId(), plan_version_id: version.id, task_id: block.task_id, start_at: block.start_at, end_at: block.end_at, locked: false, status: 'planned', version: 1, plan_id: plan.id };
            blocks.push(written);
            version.blocks.push(blockView(written));
          }
          version.blocks.sort((a: any, b: any) => a.start_at.localeCompare(b.start_at) || a.id.localeCompare(b.id));
          versions.push(version);
          Object.assign(plan, { status: 'active', current_version_id: version.id, version: plan.version + 1, updated_at: at });
          return copy(version);
        }
        case 'planner_list_blocks': {
          const query = args.query;
          const [from, to] = [parsed(query.from), parsed(query.to)];
          if (Number.isNaN(from)) throw invalid([{ path: '/from', message: '기간을 확인해 주세요.' }]);
          if (Number.isNaN(to)) throw invalid([{ path: '/to', message: '기간을 확인해 주세요.' }]);
          if (to <= from) throw invalid([{ path: '/to', message: '기간의 끝은 시작보다 늦어야 합니다.' }]);
          if (to - from > 366 * DAY) throw invalid([{ path: '/to', message: '기간은 366일까지 볼 수 있습니다.' }]);
          const limit = query.limit ?? 100;
          if (!Number.isInteger(limit) || limit < 1 || limit > 500) throw invalid([{ path: '/limit', message: LIST }]);
          let after: [string, string] | null = null;
          if (query.cursor !== undefined) {
            const [start, id] = String(query.cursor).split('|');
            if (!id || Number.isNaN(parsed(start)) || !UUID.test(id)) throw invalid([{ path: '/cursor', message: LIST }]);
            after = [iso(Date.parse(start)), id];
          }
          const matching = blocks.filter((block) => inForce(block) && Date.parse(block.start_at) < to && Date.parse(block.end_at) > from)
            .sort((a, b) => a.start_at.localeCompare(b.start_at) || a.id.localeCompare(b.id))
            .filter((block) => !after || block.start_at > after[0] || (block.start_at === after[0] && block.id > after[1]));
          const items = matching.slice(0, limit);
          const last = items[items.length - 1];
          return { items: items.map(blockView), next_cursor: matching.length > limit ? `${last.start_at}|${last.id}` : null };
        }
        case 'planner_set_block_lock': {
          if (!UUID.test(args.id)) throw invalid([{ path: 'id', message: PICK }]);
          const block = blocks.find((item) => item.id === args.id);
          const plan = block && plans.find((item) => item.id === block.plan_id && !item.deleted);
          if (!block || !plan) throw error('not_found', BLOCK_MISSING);
          if (block.version !== args.expectedVersion) throw error('version_conflict', STALE);
          if (plan.status !== 'active') throw error('illegal_transition', '승인한 계획의 블록만 잠그거나 풀 수 있습니다.');
          if (block.status !== 'planned') throw error('illegal_transition', '끝났거나 바뀐 블록은 잠그거나 풀 수 없습니다.');
          if (Date.parse(block.start_at) < Date.now()) throw error('illegal_transition', '이미 시작한 블록은 잠그거나 풀 수 없습니다.');
          if (block.locked !== args.locked) {
            Object.assign(block, { locked: args.locked, version: block.version + 1 });
            plan.version += 1;
          }
          return blockView(block);
        }
        default: throw `테스트에서 예상하지 않은 명령: ${command}`;
      }
    };
  }, { options });
}

/** What the mocked backend holds of plans: every live plan and every block (with its `plan_id`), superseded ones included. */
export async function plannerPlanState(page: Page): Promise<{ plans: PlannerPlan[]; blocks: (PlannerBlock & { plan_id: string })[] }> {
  return page.evaluate(() => (window as any).__plannerFixture.planState());
}

// ---- The day and focus: planner_today, planner_{start,pause,resume,complete,review}_session
// and planner_active_session ----

type PlannerWorkSession = import('../../src/lib/types').PlannerWorkSession;

export interface PlannerFixtureOptions {
  /** Focus sessions the backend starts with, oldest first (`task_title` is read from the tasks). */
  sessions?: PlannerWorkSession[];
}

/** A focus session as the backend returns it; ids and times are fixed unless given. */
export function plannerSession(overrides: Partial<PlannerWorkSession> = {}): PlannerWorkSession {
  return {
    id: '01937000-0000-7000-8000-00000000f001', task_id: '01937000-0000-7000-8000-0000000000a1', task_title: '보고서', block_id: null,
    state: 'active', started_at: '2026-11-16T00:00:00.000Z', ended_at: null, focused_sec: 0, paused_sec: 0, client_id: 'desktop', this_device: true, version: 1,
    created_at: '2026-11-16T00:00:00.000Z', updated_at: '2026-11-16T00:00:00.000Z', ...overrides,
  };
}

// Mirrors src-tauri/src/planner (model/focus.rs, commands.rs) and the core's
// today::get and sessions in the owner's zone (Asia/Seoul, UTC+9). The day
// reads every plan in force of the plan mock and their blocks, each block
// with its plan's id and version (DECISIONS D33): its first three blocks not
// over (planned and not ended, or the block of a session under way), with how
// many it finished and how many more are left (DECISIONS D36). Completing a
// session started from a block marks that block `done` (one version more) in
// the plan rows, so planner_today, planner_list_blocks, plannerPlanState and the
// proposals see it, and a done block cannot be locked. "Now" is the page's clock
// (Date.now()), as in the plan mock, so a test that installs page.clock moves
// the day and the session seconds.
async function mockPlannerFocus(page: Page, options: PlannerFixtureOptions) {
  await page.addInitScript(({ options }: { options: PlannerFixtureOptions }) => {
    const fixture = (window as any).__plannerFixture;
    const next: (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => Promise<any> = fixture.invoke;
    const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value));
    const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
    const failNext: Record<string, any> = {};
    const failTimes: Record<string, number> = {};
    const sessions: any[] = copy(options.sessions ?? []).map(({ task_title: _, ...session }: any) => session);
    const reviews: any[] = [];
    // Blocks a completed session finished: id → the version it became.
    const finished: Record<string, number> = {};
    let sequence = 0;
    const nextId = () => `01937000-0000-7000-8000-${(0xf100 + ++sequence).toString(16).padStart(12, '0')}`;

    type Issue = { path: string; message: string };
    const error = (code: string, message: string, issues: Issue[] = []) => ({ code, message, issues });
    const invalid = (issues: Issue[]) => error('validation_failed', issues.length === 1 ? issues[0].message : '입력값을 확인해 주세요.', issues);
    const STALE = '그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.';
    const SESSION_MISSING = '집중 기록을 찾을 수 없습니다. 최신 상태를 불러온 뒤 다시 시도해 주세요.';
    const STATE = '지금 세션 상태에서는 할 수 없는 작업입니다. 최신 상태를 불러온 뒤 다시 시도해 주세요.';
    const BUSY = '이미 집중 중인 세션이 있습니다. 그 세션을 먼저 멈추거나 끝내 주세요.';
    const TASK = '집중할 할 일을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.';
    const BLOCK = '고른 블록을 찾을 수 없거나 이 할 일의 블록이 아닙니다. 다시 골라 주세요.';
    const CHIPS = ['focus_lost', 'interrupted', 'task_larger', 'task_smaller', 'blocked_dependency', 'low_energy', 'other'];
    const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
    const MINUTE = 60_000;
    const DAY = 1_440 * MINUTE;
    const SEOUL = 540 * MINUTE;
    const iso = (ms: number) => new Date(ms).toISOString();
    const localDate = (ms: number) => new Date(ms + SEOUL).toISOString().slice(0, 10);
    const validDate = (text: unknown) => typeof text === 'string' && /^\d{4}-\d{2}-\d{2}$/.test(text)
      && !Number.isNaN(Date.parse(`${text}T00:00:00Z`)) && new Date(`${text}T00:00:00Z`).toISOString().startsWith(text);

    // A finished block reads as done unless an approval superseded it since.
    const settled = (block: any) => block.id in finished && block.status !== 'superseded'
      ? { ...block, status: 'done', version: finished[block.id] } : block;
    const basePlanState = fixture.planState;
    fixture.planState = () => {
      const state = basePlanState();
      return { ...state, blocks: state.blocks.map(settled) };
    };
    const liveTask = (id: string) => fixture.state().tasks.find((task: any) => task.id === id);
    const sessionView = (session: any) => copy({ ...session, task_title: liveTask(session.task_id)?.title ?? null });
    const versioned = (id: string, expected: number) => {
      if (!UUID.test(id)) throw invalid([{ path: 'id', message: '고른 항목을 찾을 수 없습니다. 다시 골라 주세요.' }]);
      if (!Number.isInteger(expected) || expected < 1) throw invalid([{ path: 'expected_version', message: '버전을 확인해 주세요.' }]);
      const session = sessions.find((item) => item.id === id);
      if (!session) throw error('not_found', SESSION_MISSING);
      if (session.version !== expected) throw error('version_conflict', STALE);
      return session;
    };
    const active = () => sessions.find((session) => session.state === 'active');
    // WorkSession::apply: the seconds from the cursor to now count as what the session was doing.
    const apply = (session: any, state: string) => {
      const now = Date.now();
      const cursor = Date.parse(session.started_at) + (session.focused_sec + session.paused_sec) * 1000;
      const event = Math.max(cursor, Math.max(now, Date.parse(session.started_at)));
      const delta = Math.floor((event - cursor) / 1000);
      if (session.state === 'active') session.focused_sec += delta;
      else session.paused_sec += delta;
      Object.assign(session, { state, version: session.version + 1, updated_at: iso(now), ended_at: state === 'completed' ? iso(event) : null });
    };
    // The estimated P50 a review compares with: the plans mock's minutes, else the task's base, else 60 for a goal's task.
    const estimate = (id: string) => options.estimates?.[id]
      ?? fixture.state().tasks.find((task: any) => task.id === id)?.estimate?.base.p50_minutes
      ?? (fixture.intakeState().goals.some((goal: any) => goal.task_ids.includes(id)) ? 60 : 0);

    // today::get over the plan mock's rows: the plans in force by id, their
    // blocks by start whatever the plan. The zone is the plans' when they
    // share one, the owner's when they differ, the hours' without a plan.
    const today = (date: string) => {
      const now = Date.now();
      const { tasks, availability } = fixture.state();
      const { plans, blocks } = fixture.planState();
      const inForce = plans.filter((item: any) => item.status === 'active' && item.current_version_id && !item.deleted)
        .sort((a: any, b: any) => a.id.localeCompare(b.id));
      const views = new Map(inForce.map((plan: any) => [plan.id, { id: plan.id, version: plan.version }]));
      const zones = new Set(inForce.map((plan: any) => plan.time_zone));
      const time_zone = inForce.length === 0 ? availability.time_zone : zones.size === 1 ? inForce[0].time_zone : 'Asia/Seoul';
      if (inForce.length === 0) return { date, time_zone, blocks: [], done_count: 0, more_count: 0, slack_min: 0, risk: { level: 'low', reasons: [] }, plans: [] };
      const own = blocks.filter((block: any) => views.has(block.plan_id) && block.status !== 'superseded')
        .sort((a: any, b: any) => a.start_at.localeCompare(b.start_at) || a.id.localeCompare(b.id));
      const scope: string[] = inForce.flatMap((plan: any) => plan.scope.goal_id !== undefined
        ? fixture.intakeState().goals.find((goal: any) => goal.id === plan.scope.goal_id)?.task_ids ?? []
        : plan.scope.task_ids);
      const ids = [...new Set<string>([...own.map((block: any) => block.task_id), ...scope])];
      const planTasks = ids.map((id) => tasks.find((task: any) => task.id === id)).filter(Boolean);
      const lastEnd: Record<string, number> = {};
      for (const block of own) lastEnd[block.task_id] = Math.max(lastEnd[block.task_id] ?? -Infinity, Date.parse(block.end_at));
      const reasons: any[] = [];
      let overdue = false;
      let smallest: number | null = null;
      for (const task of planTasks) {
        if (task.status === 'done' || task.due_at === null) continue;
        const due = Date.parse(task.due_at);
        if (due > now + 7 * DAY) continue;
        if (due < now) {
          overdue = true;
          reasons.push({ code: 'task_overdue', task_id: task.id, title: task.title });
        }
        const slack = Math.floor((due - Math.max(lastEnd[task.id] ?? now, now)) / MINUTE);
        smallest = smallest === null ? slack : Math.min(smallest, slack);
      }
      const negative = smallest !== null && smallest < 0;
      if (negative) reasons.push({ code: 'negative_slack', minutes: smallest });
      const onDay = (block: any) => localDate(Date.parse(block.start_at)) === date;
      const remaining = own.filter((block: any) => Date.parse(block.start_at) >= now && onDay(block))
        .reduce((sum: number, block: any) => sum + Math.round((Date.parse(block.end_at) - Date.parse(block.start_at)) / MINUTE), 0);
      const overCap = remaining > availability.prefs.max_daily_focus_min;
      if (overCap) reasons.push({ code: 'daily_focus_cap_exceeded', minutes: remaining });
      const titles = Object.fromEntries(planTasks.map((task: any) => [task.id, task.title]));
      // The blocks a session under way is on stay until it ends.
      const focused = new Set(sessions.filter((session) => session.state === 'active' || session.state === 'paused').map((session) => session.block_id));
      const ofDay = own.filter(onDay);
      const open = ofDay.filter((block: any) => block.status === 'planned' && (Date.parse(block.end_at) > now || focused.has(block.id)));
      return {
        date, time_zone,
        blocks: open.slice(0, 3)
          .map(({ plan_id, ...block }: any) => ({ ...block, title: titles[block.task_id] ?? null, plan: views.get(plan_id) })),
        done_count: ofDay.filter((block: any) => block.status === 'done').length,
        more_count: Math.max(0, open.length - 3),
        slack_min: smallest ?? 0,
        risk: { level: overdue || negative ? 'high' : overCap ? 'medium' : 'low', reasons: reasons.slice(0, 20) },
        plans: [...views.values()],
      };
    };

    const commands = new Set(['planner_today', 'planner_start_session', 'planner_pause_session', 'planner_resume_session',
      'planner_complete_session', 'planner_review_session', 'planner_active_session']);
    const writes = new Set(['planner_start_session', 'planner_pause_session', 'planner_resume_session', 'planner_complete_session', 'planner_review_session']);
    const baseFailNext = fixture.failNext;
    fixture.failNext = (command: string, failure: any, times: number) => {
      if (!commands.has(command)) return baseFailNext(command, failure, times);
      failNext[command] = failure;
      failTimes[command] = times;
    };
    for (const [command, failure] of Object.entries(options.failNext ?? {})) if (commands.has(command)) fixture.failNext(command, failure, 1);
    fixture.focusState = () => copy({ sessions: sessions.map(sessionView), reviews });
    fixture.invoke = async (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => {
      if (!commands.has(command)) {
        if (command === 'planner_set_block_lock' && args.id in finished) {
          const block = fixture.planState().blocks.find((item: any) => item.id === args.id);
          if (block?.status === 'done') {
            if (options.delay) await wait(options.delay);
            if (block.version !== args.expectedVersion) throw error('version_conflict', STALE);
            throw error('illegal_transition', '끝났거나 바뀐 블록은 잠그거나 풀 수 없습니다.');
          }
        }
        const result = await next(command, args, extensions);
        return command === 'planner_list_blocks' ? { ...result, items: result.items.map(settled) } : result;
      }
      if (options.delay) await wait(options.delay);
      const failure = failNext[command];
      if (failure) {
        failTimes[command] -= 1;
        if (failTimes[command] <= 0) { delete failNext[command]; delete failTimes[command]; }
        throw copy(failure);
      }
      if (writes.has(command) && !extensions.some((extension) => extension.id === 'planner' && extension.enabled)) {
        throw error('forbidden', '계획 확장 기능이 꺼져 있습니다.');
      }
      switch (command) {
        case 'planner_today': {
          const date = args.date ?? localDate(Date.now());
          if (!validDate(date)) throw invalid([{ path: '/date', message: '날짜를 확인해 주세요.' }]);
          return today(date);
        }
        case 'planner_start_session': {
          const { task_id, block_id } = args.session;
          const shape: Issue[] = [];
          if (!UUID.test(task_id)) shape.push({ path: '/task_id', message: TASK });
          if (block_id !== undefined && block_id !== null && !UUID.test(block_id)) shape.push({ path: '/block_id', message: BLOCK });
          if (shape.length) throw invalid(shape);
          if (block_id) {
            const block = fixture.planState().blocks.find((item: any) => item.id === block_id);
            if (!block || block.task_id !== task_id) throw invalid([{ path: '/block_id', message: BLOCK }]);
          }
          if (active()) throw error('active_session_exists', BUSY);
          if (!liveTask(task_id)) throw invalid([{ path: '/task_id', message: TASK }]);
          const at = iso(Date.now());
          const session = {
            id: nextId(), task_id, block_id: block_id ?? null, state: 'active', started_at: at, ended_at: null,
            focused_sec: 0, paused_sec: 0, client_id: 'desktop', this_device: true, version: 1, created_at: at, updated_at: at,
          };
          sessions.push(session);
          return sessionView(session);
        }
        case 'planner_pause_session':
        case 'planner_resume_session':
        case 'planner_complete_session': {
          const session = versioned(args.id, args.expectedVersion);
          const [from, to] = command === 'planner_pause_session' ? [['active'], 'paused']
            : command === 'planner_resume_session' ? [['paused'], 'active'] : [['active', 'paused'], 'completed'];
          if (!(from as string[]).includes(session.state)) throw error('session_state_conflict', STATE);
          if (to === 'active' && active()) throw error('active_session_exists', BUSY);
          apply(session, to as string);
          if (to === 'completed' && session.block_id) {
            const block = fixture.planRows().blocks.find((item: any) => item.id === session.block_id);
            if (block && block.status !== 'superseded') {
              Object.assign(block, { status: 'done', version: block.version + 1 });
              finished[block.id] = block.version;
            }
          }
          return sessionView(session);
        }
        case 'planner_review_session': {
          const review = args.review;
          const shape: Issue[] = [];
          if (!['done', 'partial', 'blocked'].includes(review.outcome)) shape.push({ path: '/outcome', message: '어떻게 되었는지 골라 주세요.' });
          const chips: string[] = review.reason_chips ?? [];
          chips.forEach((chip, index) => {
            if (!CHIPS.includes(chip)) shape.push({ path: `/reason_chips/${index}`, message: '이유를 확인해 주세요.' });
          });
          if (shape.length) throw invalid(shape);
          if (chips.length > 10) throw invalid([{ path: '/reason_chips', message: '이유는 10개까지 고를 수 있습니다.' }]);
          if (new Set(chips).size !== chips.length) throw invalid([{ path: '/reason_chips', message: '같은 이유를 두 번 고를 수 없습니다.' }]);
          const note = review.note ?? null;
          if (note !== null && note.length > 2000) throw invalid([{ path: '/note', message: '메모는 2,000자까지 쓸 수 있습니다.' }]);
          if (note !== null && note.includes(String.fromCharCode(0))) throw invalid([{ path: '/note', message: '메모에 쓸 수 없는 문자가 있습니다.' }]);
          const session = versioned(args.id, args.expectedVersion);
          if (session.state !== 'completed') throw error('session_state_conflict', '끝낸 집중만 회고할 수 있습니다.');
          if (reviews.some((item) => item.session_id === session.id)) throw error('session_state_conflict', '이미 회고를 남긴 집중입니다.');
          const focused = sessions.filter((item) => item.task_id === session.task_id && item.state === 'completed')
            .reduce((sum, item) => sum + item.focused_sec, 0);
          const estimated = estimate(session.task_id);
          const actual = Math.round(focused / 60);
          reviews.push({ session_id: session.id, outcome: review.outcome, reason_chips: chips, note });
          return { task_id: session.task_id, estimated_p50: estimated, actual_focus_min: actual, quality: estimated > 0 && actual > 0 ? 'ok' : 'outlier' };
        }
        case 'planner_active_session': {
          const current = active() ?? sessions.filter((session) => session.state === 'paused')
            .sort((a, b) => b.updated_at.localeCompare(a.updated_at) || b.id.localeCompare(a.id))[0];
          return current ? sessionView(current) : null;
        }
        default: throw `테스트에서 예상하지 않은 명령: ${command}`;
      }
    };
  }, { options });
}

/** What the mocked backend holds of focus: every session (with its task title) and the reviews, oldest first. */
export async function plannerFocusState(page: Page): Promise<{ sessions: PlannerWorkSession[]; reviews: { session_id: string; outcome: string; reason_chips: string[]; note: string | null }[] }> {
  return page.evaluate(() => (window as any).__plannerFixture.focusState());
}

// ---- Today proposals: planner_shrink_today, planner_reschedule_today and
// planner_approve_today_proposal ----

type PlannerTodayProposal = import('../../src/lib/types').PlannerTodayProposal;

// Mirrors src-tauri/src/planner (model/proposal.rs, error.rs) and the core's
// today_proposals over the plan mock's rows, in the owner's zone (Asia/Seoul,
// UTC+9). A proposal changes the blocks of one plan in force (DECISIONS D33),
// made against that plan's version; nothing but the proposal is stored until it
// is approved. A move takes, block by block, the first start on the five-minute
// grid from five minutes after the block's start (or from the start of
// `to_date`, which must lie inside the plan's horizon) in the hours' windows of
// the horizon less the blocks in force that stay, that the validator accepts with
// the blocks moved before it (DECISIONS D37). The validator is a stand-in for the
// scheduler's: a changed block may not overlap a block in force (H1), take its day
// past the daily focus limit (H6), be shorter than its task's shortest session
// when the task may be split (H5: the task's, else 30 minutes) or change its
// length when it may not (H5); it does not model the break rule. A finished block
// is history (DECISIONS D35): no proposal changes it or writes it again, and a
// proposal whose blocks overlap one finished since is refused as stale. A
// proposal expires a day after it was made. Approving it checks the plan, its
// version and the hours again, supersedes the plan's unlocked blocks from now on
// that are not finished and writes the proposal's blocks as new rows (new ids),
// the plan one version more. "Now" is the page's clock (Date.now()).
async function mockPlannerProposals(page: Page, options: PlannerFixtureOptions) {
  await page.addInitScript(({ options }: { options: PlannerFixtureOptions }) => {
    const fixture = (window as any).__plannerFixture;
    const next: (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => Promise<any> = fixture.invoke;
    const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value));
    const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
    const failNext: Record<string, any> = {};
    const failTimes: Record<string, number> = {};
    const proposals: any[] = [];
    let sequence = 0;
    const nextId = () => `01937000-0000-7000-8000-${(0xf800 + ++sequence).toString(16).padStart(12, '0')}`;

    type Issue = { path: string; message: string };
    const error = (code: string, message: string, issues: Issue[] = []) => ({ code, message, issues });
    const invalid = (issues: Issue[]) => error('validation_failed', issues.length === 1 ? issues[0].message : '입력값을 확인해 주세요.', issues);
    const STALE = '그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.';
    const HOURS_CHANGED = '그사이 가용 시간이 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.';
    const NO_PLAN = '승인한 계획이 없습니다. 먼저 계획을 세워 주세요.';
    const NOT_A_BLOCK = '승인한 계획의 블록이 아닙니다. 오늘을 다시 불러와 주세요.';
    const ONE_PLAN = '한 번에 한 계획의 블록만 옮길 수 있습니다. 계획마다 따로 골라 주세요.';
    const STARTED = '이미 시작한 블록은 바꿀 수 없습니다.';
    const FINISHED = '끝낸 블록은 바꿀 수 없습니다.';
    const LOCKED = '잠근 블록은 바꿀 수 없습니다. 먼저 잠금을 풀어 주세요.';
    const NO_ROOM = '계획 기간 안에 이 블록을 옮길 빈 시간이 없습니다.';
    const COUNT = '옮길 블록은 1개에서 50개까지 고를 수 있습니다.';
    const LONGER = '줄인 길이는 지금 블록 길이보다 길 수 없습니다.';
    const LENGTH = '줄일 길이는 1분에서 100,000분 사이로 정해 주세요.';
    const HORIZON = '옮길 날짜는 계획 기간 안에서 골라 주세요.';
    const PICK = '고른 항목을 찾을 수 없습니다. 다시 골라 주세요.';
    const MISSING = '제안을 찾을 수 없습니다. 오늘을 다시 불러온 뒤 다시 제안해 주세요.';
    const APPROVED = '이미 승인한 제안입니다. 오늘을 다시 불러와 주세요.';
    const EXPIRED = '만든 지 하루가 지난 제안입니다. 다시 제안해 주세요.';
    const PLAN_CHANGED = '그사이 계획이 바뀌었습니다. 오늘을 다시 불러온 뒤 다시 제안해 주세요.';
    const VANISHED = '계획에 넣은 할 일이 그사이 삭제되었거나 끝났습니다. 계획을 다시 세워 주세요.';
    const BREAKS = '이렇게 바꾸면 다른 일정이나 시간 조건과 맞지 않습니다. 다른 길이나 날짜를 골라 주세요.';
    const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
    const MINUTE = 60_000;
    const DAY = 1_440 * MINUTE;
    const GRID = 5 * MINUTE;
    const SEOUL = 540 * MINUTE;
    const iso = (ms: number) => new Date(ms).toISOString();
    const localDate = (ms: number) => new Date(ms + SEOUL).toISOString().slice(0, 10);
    const midnight = (date: string) => Date.parse(`${date}T00:00:00Z`) - SEOUL;
    const validDate = (text: unknown) => typeof text === 'string' && /^\d{4}-\d{2}-\d{2}$/.test(text)
      && !Number.isNaN(Date.parse(`${text}T00:00:00Z`)) && new Date(`${text}T00:00:00Z`).toISOString().startsWith(text);
    const span = (block: { start_at: string; end_at: string }) => [Date.parse(block.start_at), Date.parse(block.end_at)];
    const minutes = (block: { start_at: string; end_at: string }) => Math.round((Date.parse(block.end_at) - Date.parse(block.start_at)) / MINUTE);
    const rows = () => fixture.planRows();
    const inForcePlans = () => rows().plans.filter((plan: any) => plan.status === 'active' && plan.current_version_id && !plan.deleted);
    const live = (block: any) => block.status !== 'superseded' && inForcePlans().some((plan: any) => plan.id === block.plan_id);
    const liveTask = (id: string) => fixture.state().tasks.find((task: any) => task.id === id);

    // The plan in force the blocks belong to (a superseded block still names it); `unknown` for an id of none.
    const planOf = (ids: string[], path: string, unknown: unknown) => {
      const plans = inForcePlans();
      if (!plans.length) throw error('not_found', NO_PLAN);
      let found: any = null;
      for (const id of ids) {
        const block = rows().blocks.find((item: any) => item.id === id);
        const plan = block && plans.find((item: any) => item.id === block.plan_id);
        if (!plan) throw unknown;
        if (found && found.id !== plan.id) throw invalid([{ path, message: ONE_PLAN }]);
        found = plan;
      }
      return found;
    };
    // The stand-in validator over the blocks a proposal writes in place of `replaced`.
    const check = (replaced: Set<string>, changed: any[]) => {
      const { availability } = fixture.state();
      const staying = rows().blocks.filter((block: any) => live(block) && !replaced.has(block.id));
      const found: any[] = [];
      for (const block of changed) {
        const [start, end] = span(block);
        if ([...staying, ...changed].some((other) => other !== block && Date.parse(other.start_at) < end && Date.parse(other.end_at) > start)) {
          found.push({ code: 'H1', task_id: null, message_code: 'h1_active_block_overlap', params: {} });
        }
        const task = liveTask(block.task_id);
        const before = rows().blocks.find((item: any) => item.id === block.block_id);
        // A task done in one go keeps its time in one block, unless the scheduler split it over the focus
        // limits (more than one of its blocks in force): then a block of it may change length.
        const whole = task && !task.splittable && rows().blocks.filter((item: any) => live(item) && item.task_id === block.task_id).length < 2;
        if (whole && before && minutes(block) !== minutes(before)) {
          found.push({ code: 'H5', task_id: block.task_id, message_code: 'h5_unsplittable_single_block', params: { requiredMin: minutes(before), taskId: block.task_id } });
        }
        // A split task keeps to its sessions; one done in one go that the scheduler split, to half an hour or more.
        const session = task?.splittable ? task.session ?? { min_minutes: 30, max_minutes: 90 } : { min_minutes: 30, max_minutes: 60 };
        if (task && !whole && minutes(block) < session.min_minutes) {
          found.push({
            code: 'H5', task_id: block.task_id, message_code: 'h5_session_out_of_bounds',
            params: { durationMin: minutes(block), endAt: block.end_at, maxSessionMin: session.max_minutes, minSessionMin: session.min_minutes, startAt: block.start_at, taskId: block.task_id },
          });
        }
      }
      for (const date of [...new Set(changed.map((block) => localDate(Date.parse(block.start_at))))].sort()) {
        const total = [...staying, ...changed].filter((block) => localDate(Date.parse(block.start_at)) === date).reduce((sum, block) => sum + minutes(block), 0);
        if (total > availability.prefs.max_daily_focus_min) {
          found.push({ code: 'H6', task_id: null, message_code: 'h6_daily_focus_exceeded', params: { date, maxDailyFocusMin: availability.prefs.max_daily_focus_min, totalMin: total } });
        }
      }
      if (found.length) throw { ...error('constraint_violation', BREAKS), violations: found };
    };
    const view = (proposal: any) => copy({
      id: proposal.id, plan_id: proposal.plan_id, kind: proposal.kind, date: proposal.date, time_zone: proposal.time_zone,
      base_plan_version_id: proposal.base_plan_version_id, availability_version: proposal.availability_version,
      blocks: proposal.blocks.map((block: any) => ({ block_id: block.block_id, task_id: block.task_id, title: liveTask(block.task_id)?.title ?? null, start_at: block.start_at, end_at: block.end_at })),
      expires_at: proposal.expires_at, version: 1, created_at: proposal.created_at,
    });
    // A pending proposal: the changed blocks and, for the approval, the plan's future unlocked blocks with them in place.
    const persist = (plan: any, kind: string, date: string, changed: any[]) => {
      const now = Date.now();
      const replaced = new Set(changed.map((block) => block.block_id));
      const candidate = rows().blocks
        .filter((block: any) => block.plan_id === plan.id && live(block) && !block.locked && block.status !== 'done' && Date.parse(block.start_at) >= now && !replaced.has(block.id))
        .map((block: any) => ({ task_id: block.task_id, start_at: block.start_at, end_at: block.end_at }))
        .concat(changed.map((block) => ({ task_id: block.task_id, start_at: block.start_at, end_at: block.end_at })))
        .sort((a: any, b: any) => a.start_at.localeCompare(b.start_at));
      const proposal = {
        id: nextId(), plan_id: plan.id, kind, date, time_zone: plan.time_zone, base_plan_version_id: plan.current_version_id,
        base_version: plan.version, availability_version: fixture.state().availability.version, blocks: changed, candidate,
        state: 'pending', expires_at: iso(now + DAY), created_at: iso(now),
      };
      proposals.push(proposal);
      return view(proposal);
    };
    // The hours' windows in [from, to) less the blocks that stay.
    const room = (from: number, to: number, busy: any[]) => {
      let free: { start: number; end: number }[] = rows().windows(fixture.state().availability, from, to).map(({ start, end }: any) => ({ start, end }));
      for (const block of busy) {
        const [start, end] = span(block);
        free = free.flatMap((slot) => end <= slot.start || start >= slot.end ? [slot]
          : [...(start > slot.start ? [{ start: slot.start, end: start }] : []), ...(end < slot.end ? [{ start: end, end: slot.end }] : [])]);
      }
      return free.sort((a, b) => a.start - b.start);
    };

    const commands = new Set(['planner_shrink_today', 'planner_reschedule_today', 'planner_approve_today_proposal']);
    const baseFailNext = fixture.failNext;
    fixture.failNext = (command: string, failure: any, times: number) => {
      if (!commands.has(command)) return baseFailNext(command, failure, times);
      failNext[command] = failure;
      failTimes[command] = times;
    };
    for (const [command, failure] of Object.entries(options.failNext ?? {})) if (commands.has(command)) fixture.failNext(command, failure, 1);
    fixture.proposalState = () => proposals.map((proposal) => ({ ...view(proposal), state: proposal.state }));
    fixture.invoke = async (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => {
      if (!commands.has(command)) return next(command, args, extensions);
      if (options.delay) await wait(options.delay);
      const failure = failNext[command];
      if (failure) {
        failTimes[command] -= 1;
        if (failTimes[command] <= 0) { delete failNext[command]; delete failTimes[command]; }
        throw copy(failure);
      }
      if (!extensions.some((extension) => extension.id === 'planner' && extension.enabled)) {
        throw error('forbidden', '계획 확장 기능이 꺼져 있습니다.');
      }
      const now = Date.now();
      switch (command) {
        case 'planner_shrink_today': {
          const { date, block_id, target_min } = args.shrink;
          const notBlock = invalid([{ path: '/block_id', message: NOT_A_BLOCK }]);
          if (!UUID.test(block_id)) throw notBlock;
          if (!validDate(date)) throw invalid([{ path: '/date', message: '날짜를 확인해 주세요.' }]);
          if (!Number.isInteger(target_min) || target_min < 1 || target_min > 100_000) throw invalid([{ path: '/target_min', message: LENGTH }]);
          const plan = planOf([block_id], '/block_id', notBlock);
          if (plan.version !== args.expectedVersion) throw error('version_conflict', STALE);
          const target = rows().blocks.find((block: any) => block.id === block_id && live(block));
          if (!target) throw notBlock;
          if (Date.parse(target.start_at) < now) throw invalid([{ path: '/block_id', message: STARTED }]);
          if (target.status === 'done') throw invalid([{ path: '/block_id', message: FINISHED }]);
          if (target.locked) throw invalid([{ path: '/block_id', message: LOCKED }]);
          if (target_min > minutes(target)) throw invalid([{ path: '/target_min', message: LONGER }]);
          const changed = [{ block_id, task_id: target.task_id, start_at: target.start_at, end_at: iso(Date.parse(target.start_at) + target_min * MINUTE) }];
          check(new Set([block_id]), changed);
          return persist(plan, 'shrink', date, changed);
        }
        case 'planner_reschedule_today': {
          const { date, block_ids, to_date } = args.reschedule;
          const malformed = (block_ids as string[]).flatMap((id, index) => UUID.test(id) ? [] : [{ path: `/block_ids/${index}`, message: NOT_A_BLOCK }]);
          if (malformed.length) throw invalid(malformed);
          if (!validDate(date)) throw invalid([{ path: '/date', message: '날짜를 확인해 주세요.' }]);
          if (!block_ids.length || block_ids.length > 50) throw invalid([{ path: '/block_ids', message: COUNT }]);
          if (to_date !== undefined && to_date !== null && !validDate(to_date)) throw invalid([{ path: '/to_date', message: '옮길 날짜를 확인해 주세요.' }]);
          const ids = [...new Set<string>(block_ids)];
          const notAll = invalid([{ path: '/block_ids', message: NOT_A_BLOCK }]);
          const plan = planOf(ids, '/block_ids', notAll);
          if (plan.version !== args.expectedVersion) throw error('version_conflict', STALE);
          const original = rows().blocks.filter((block: any) => block.plan_id === plan.id && live(block) && ids.includes(block.id))
            .sort((a: any, b: any) => a.start_at.localeCompare(b.start_at) || a.id.localeCompare(b.id));
          if (original.length !== ids.length) throw notAll;
          if (original.some((block: any) => Date.parse(block.start_at) < now)) throw invalid([{ path: '/block_ids', message: STARTED }]);
          if (original.some((block: any) => block.status === 'done')) throw invalid([{ path: '/block_ids', message: FINISHED }]);
          if (original.some((block: any) => block.locked)) throw invalid([{ path: '/block_ids', message: LOCKED }]);
          const [from, to] = [Date.parse(plan.horizon.start), Date.parse(plan.horizon.end)];
          let dayStart: number | null = null;
          if (to_date) {
            dayStart = midnight(to_date);
            if (dayStart < from || dayStart + DAY > to) throw invalid([{ path: '/to_date', message: HORIZON }]);
          }
          const staying = rows().blocks.filter((block: any) => live(block) && !ids.includes(block.id) && Date.parse(block.start_at) >= now);
          const free = room(from, to, staying);
          const placed: any[] = [];
          for (const block of original) {
            const length = minutes(block) * MINUTE;
            const search = Math.max(now, dayStart ?? Date.parse(block.start_at) + GRID);
            let moved: any = null;
            for (const slot of free) {
              for (let start = Math.ceil(Math.max(slot.start, search) / GRID) * GRID; !moved && start + length <= slot.end; start += GRID) {
                const tried = { block_id: block.id, task_id: block.task_id, start_at: iso(start), end_at: iso(start + length) };
                try {
                  check(new Set(ids), [...placed, tried]);
                  moved = tried;
                } catch {
                  // The validator refuses this start: the next one on the grid.
                }
              }
              if (moved) break;
            }
            if (!moved) throw invalid([{ path: '/block_ids', message: NO_ROOM }]);
            placed.push(moved);
          }
          const changed = placed;
          check(new Set(ids), changed);
          return persist(plan, 'reschedule', date, changed);
        }
        case 'planner_approve_today_proposal': {
          if (!UUID.test(args.id)) throw invalid([{ path: 'id', message: PICK }]);
          const proposal = proposals.find((item) => item.id === args.id);
          if (!proposal) throw error('not_found', MISSING);
          if (proposal.state === 'approved') throw error('illegal_transition', APPROVED);
          if (Date.parse(proposal.expires_at) < now) throw error('illegal_transition', EXPIRED);
          if (args.availabilityVersion !== proposal.availability_version) throw error('availability_changed', HOURS_CHANGED);
          const plans = inForcePlans();
          if (!plans.length) throw error('not_found', NO_PLAN);
          const plan = plans.find((item: any) => item.id === proposal.plan_id);
          if (!plan || plan.current_version_id !== proposal.base_plan_version_id) throw error('illegal_transition', PLAN_CHANGED);
          if (plan.version !== proposal.base_version) throw error('version_conflict', STALE);
          if (fixture.state().availability.version !== proposal.availability_version) throw error('availability_changed', HOURS_CHANGED);
          if (proposal.candidate.some((block: any) => liveTask(block.task_id)?.status !== 'todo' && liveTask(block.task_id)?.status !== 'in_progress')) {
            throw error('illegal_transition', VANISHED);
          }
          // A block finished since the proposal was made would be written again as planned work.
          const finishedSince = rows().blocks.some((block: any) => block.plan_id === plan.id && live(block) && block.status === 'done'
            && proposal.candidate.some((written: any) => Date.parse(written.start_at) < Date.parse(block.end_at) && Date.parse(written.end_at) > Date.parse(block.start_at)));
          if (finishedSince) throw error('illegal_transition', PLAN_CHANGED);
          check(new Set(proposal.blocks.map((block: any) => block.block_id)), proposal.blocks);
          const { blocks, versions, nextId: rowId } = rows();
          for (const block of blocks) {
            if (block.plan_id === plan.id && block.status !== 'superseded' && block.status !== 'done' && !block.locked && Date.parse(block.start_at) >= now) {
              Object.assign(block, { status: 'superseded', version: block.version + 1 });
            }
          }
          // A plan the test seeded holds a version the mock never wrote.
          const earlier = versions.filter((item: any) => item.plan_id === plan.id).map((item: any) => item.seq);
          const seeded = !versions.some((item: any) => item.id === plan.current_version_id);
          const version = {
            id: rowId(), plan_id: plan.id, seq: Math.max(seeded ? 1 : 0, ...earlier) + 1, candidate_id: null, created_by: 'user',
            availability_version: proposal.availability_version, version: 1, created_at: iso(now), blocks: [] as any[],
          };
          for (const block of proposal.candidate) {
            const written = { id: rowId(), plan_version_id: version.id, task_id: block.task_id, start_at: block.start_at, end_at: block.end_at, locked: false, status: 'planned', version: 1, plan_id: plan.id };
            blocks.push(written);
            const { plan_id: _, ...shown } = written;
            version.blocks.push(shown);
          }
          version.blocks.sort((a: any, b: any) => a.start_at.localeCompare(b.start_at) || a.id.localeCompare(b.id));
          versions.push(version);
          Object.assign(plan, { status: 'active', current_version_id: version.id, version: plan.version + 1, updated_at: iso(now) });
          proposal.state = 'approved';
          return copy(version);
        }
        default: throw `테스트에서 예상하지 않은 명령: ${command}`;
      }
    };
  }, { options });
}

/** Every today proposal the mocked backend made, oldest first, with its state (`pending` or `approved`). */
export async function plannerProposalState(page: Page): Promise<(PlannerTodayProposal & { state: 'pending' | 'approved' })[]> {
  return page.evaluate(() => (window as any).__plannerFixture.proposalState());
}

// ---- Block reminder clicks: the planner://block-reminder-clicked event and
// planner_block_reminder_activation ----

export interface PlannerFixtureOptions {
  /** A block reminder clicked before the window listened, by block id: the activation command hands it over once. */
  pendingBlockReminder?: string;
}

// Mirrors src-tauri/src/proactive (mod.rs, blocks.rs): a click raises the event
// with the block's id, and the one-shot command takes the pending click and
// returns it only while the planner extension is on. fixture.ts keeps its event
// listeners to itself, so this wraps the IPC internals mockDesktop installed
// (mockDesktop runs first) to find the window's listener for this event.
async function mockPlannerReminders(page: Page, options: PlannerFixtureOptions) {
  await page.addInitScript(({ options }: { options: PlannerFixtureOptions }) => {
    const EVENT = 'planner://block-reminder-clicked';
    const fixture = (window as any).__plannerFixture;
    const internals = (window as any).__TAURI_INTERNALS__;
    const next: (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => Promise<any> = fixture.invoke;
    const callbacks = new Map<number, (event: { event: string; id: number; payload: unknown }) => void>();
    let handler: number | null = null;
    let pending: string | null = options.pendingBlockReminder ?? null;
    let eventId = 0;
    if (internals) {
      const transform = internals.transformCallback;
      internals.transformCallback = (callback: any, once?: boolean) => {
        const id = transform(callback, once);
        callbacks.set(id, callback);
        return id;
      };
      const invoke = internals.invoke;
      internals.invoke = (command: string, args: any = {}, invokeOptions?: unknown) => {
        if (command === 'plugin:event|listen' && args.event === EVENT) handler = args.handler;
        if (command === 'plugin:event|unlisten' && args.event === EVENT) handler = null;
        return invoke(command, args, invokeOptions);
      };
    }
    // A click on a block's reminder; `keepPending` also leaves it for the activation command.
    fixture.emitBlockReminder = (blockId: string, keepPending = false) => {
      if (keepPending) pending = blockId;
      if (handler !== null) callbacks.get(handler)?.({ event: EVENT, id: ++eventId, payload: blockId });
    };
    fixture.blockReminderListening = () => handler !== null;
    fixture.invoke = async (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => {
      if (command !== 'planner_block_reminder_activation') return next(command, args, extensions);
      const block = pending;
      pending = null;
      return block && extensions.some((extension) => extension.id === 'planner' && extension.enabled) ? block : null;
    };
  }, { options });
}

/** Clicks a block reminder: the window hears the event (and, with `keepPending`, the activation command still holds it). */
export async function emitBlockReminder(page: Page, blockId: string, keepPending = false) {
  await page.evaluate(({ blockId, keepPending }) => (window as any).__plannerFixture.emitBlockReminder(blockId, keepPending), { blockId, keepPending });
}

/** Whether the window listens for block reminder clicks. */
export async function blockReminderListening(page: Page): Promise<boolean> {
  return page.evaluate(() => (window as any).__plannerFixture.blockReminderListening());
}

// ---- Folders: planner_list_projects, planner_create_project and
// planner_update_project ----

type PlannerProject = import('../../src/lib/types').PlannerProject;

export interface PlannerFixtureOptions {
  /** The folders the backend starts with, oldest first, the Inbox leading; the Inbox alone otherwise. */
  projects?: PlannerProject[];
}

/** A folder as the backend lists it: the Inbox unless overridden. */
export function plannerProject(overrides: Partial<PlannerProject> = {}): PlannerProject {
  return {
    id: PLANNER_INBOX, title: 'Inbox', kind: 'inbox', archived: false, version: 1,
    created_at: '2026-11-13T12:00:00.000Z', updated_at: '2026-11-13T12:00:00.000Z', ...overrides,
  };
}

// Mirrors src-tauri/src/planner (model/project.rs, error.rs) over the core's
// projects::{list, create, update}: every folder oldest first, the update's
// checks in the core's order (missing, stale, archiving the Inbox, renaming an
// archived folder, an empty patch that keeps the version, the title) with the
// Korean errors, and writes refused while the planner is off. A task created or
// moved into a folder that does not exist is not_found, as
// tasks::require_project answers. failPlannerNext reaches these commands too.
async function mockPlannerProjects(page: Page, options: PlannerFixtureOptions) {
  await page.addInitScript(({ options, inbox }: { options: PlannerFixtureOptions; inbox: PlannerProject }) => {
    const fixture = (window as any).__plannerFixture;
    const next: (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => Promise<any> = fixture.invoke;
    const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value));
    const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
    const COMMANDS = new Set(['planner_list_projects', 'planner_create_project', 'planner_update_project']);
    const failNext: Record<string, PlannerError> = Object.fromEntries(Object.entries(options.failNext ?? {}).filter(([command]) => COMMANDS.has(command)));
    const failTimes: Record<string, number> = {};
    const projects: PlannerProject[] = copy(options.projects ?? [inbox]);
    let sequence = 0;
    let clock = Date.parse('2026-11-20T12:00:00.000Z');
    const now = () => new Date(clock += 1000).toISOString();
    const nextId = () => `01937000-0000-7000-8000-${(0xf000 + ++sequence).toString(16).padStart(12, '0')}`;

    const error = (code: string, message: string, issues: { path: string; message: string }[] = []) => ({ code, message, issues });
    const invalid = (path: string, message: string) => error('validation_failed', message, [{ path, message }]);
    const STALE = '그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.';
    const MISSING = '폴더를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.';
    // validate_project_title: not blank (U+3000 included), at most 200 characters.
    const checkTitle = (title: unknown) => {
      if (typeof title !== 'string' || !title.trim()) throw invalid('title', '제목을 입력해 주세요.');
      if ([...title].length > 200) throw invalid('title', '제목은 200자까지 쓸 수 있습니다.');
    };

    fixture.projectState = () => copy(projects);
    // Another device changed a folder: its version moves on.
    fixture.changeProject = (id: string, changes: Partial<PlannerProject>) => {
      const project = projects.find((item) => item.id === id);
      if (project) Object.assign(project, copy(changes), { version: project.version + 1, updated_at: now() });
    };
    const failOthers = fixture.failNext;
    fixture.failNext = (command: string, failure: PlannerError, times: number) => {
      if (!COMMANDS.has(command)) return failOthers(command, failure, times);
      failNext[command] = failure;
      failTimes[command] = times;
    };
    fixture.invoke = async (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => {
      const enabled = extensions.some((extension) => extension.id === 'planner' && extension.enabled);
      if (!COMMANDS.has(command)) {
        // After the task's own checks (missing, stale), the folder it names must exist.
        const named = command === 'planner_create_task' ? args.task?.project_id : command === 'planner_update_task' ? args.patch?.project_id : undefined;
        const task = command === 'planner_update_task' ? fixture.state().tasks.find((item: { id: string }) => item.id === args.id) : null;
        const checked = command === 'planner_create_task' || (task && task.version === args.expectedVersion);
        if (enabled && checked && named !== undefined && !projects.some((project) => project.id === named)) throw error('not_found', MISSING);
        return next(command, args, extensions);
      }
      if (options.delay) await wait(options.delay);
      const failure = failNext[command];
      if (failure) {
        failTimes[command] = (failTimes[command] ?? 1) - 1;
        if (failTimes[command] <= 0) {
          delete failNext[command];
          delete failTimes[command];
        }
        throw copy(failure);
      }
      if (command !== 'planner_list_projects' && !enabled) throw error('forbidden', '계획 확장 기능이 꺼져 있습니다.');
      switch (command) {
        case 'planner_list_projects': {
          const query = args.query ?? {};
          const limit = query.limit ?? 20;
          if (!Number.isInteger(limit) || limit < 1 || limit > 100) throw invalid('limit', '목록을 이어서 불러오지 못했습니다. 처음부터 다시 불러와 주세요.');
          const start = query.cursor ? Number(query.cursor) : 0;
          return { items: copy(projects.slice(start, start + limit)), next_cursor: start + limit < projects.length ? String(start + limit) : null };
        }
        case 'planner_create_project': {
          checkTitle(args.project?.title);
          const at = now();
          const project: PlannerProject = { id: nextId(), title: args.project.title, kind: 'normal', archived: false, version: 1, created_at: at, updated_at: at };
          projects.push(project);
          return copy(project);
        }
        default: {
          const project = projects.find((item) => item.id === args.id);
          if (!project) throw error('not_found', MISSING);
          if (project.version !== args.expectedVersion) throw error('version_conflict', STALE);
          const patch: { title?: string; archived?: boolean } = args.patch ?? {};
          if (project.kind === 'inbox' && patch.archived === true) throw invalid('archived', '기본 폴더는 보관할 수 없습니다.');
          if (project.archived && patch.title !== undefined && patch.archived !== false) throw invalid('title', '보관한 폴더는 되살리면서 이름을 바꿀 수 있습니다.');
          if (patch.title === undefined && patch.archived === undefined) return copy(project);
          if (patch.title !== undefined) checkTitle(patch.title);
          if (patch.title !== undefined) project.title = patch.title;
          if (patch.archived !== undefined) project.archived = patch.archived;
          Object.assign(project, { version: project.version + 1, updated_at: now() });
          return copy(project);
        }
      }
    };
  }, { options, inbox: plannerProject() });
}

/** What the mocked backend holds of folders: every folder, oldest first. */
export async function plannerProjectState(page: Page): Promise<PlannerProject[]> {
  return page.evaluate(() => (window as any).__plannerFixture.projectState());
}

/** Changes a folder behind the screen's back, as another device would; its version moves on. */
export async function changePlannerProject(page: Page, id: string, changes: Partial<PlannerProject>) {
  await page.evaluate(({ id, changes }) => (window as any).__plannerFixture.changeProject(id, changes), { id, changes });
}


// ---- Appointments: planner_{list,create,update,delete}_commitment(s), and the
// planner's part of calendar_export ----

type PlannerCommitment = import('../../src/lib/types').PlannerCommitment;

export interface PlannerFixtureOptions {
  /** Appointments the backend starts with. */
  commitments?: PlannerCommitment[];
}

/** An appointment as the backend returns it; ids and times are fixed unless given (once, 2026-11-25 14:00–15:30 in Seoul, a plain 약속). */
export function plannerCommitment(overrides: Partial<PlannerCommitment> = {}): PlannerCommitment {
  return {
    id: '01937000-0000-7000-8000-00000000c501', title: '동아리 회의', start_at: '2026-11-25T05:00:00.000Z', end_at: '2026-11-25T06:30:00.000Z',
    time_zone: 'Asia/Seoul', rrule: null, source: 'manual', kind: 'appointment', term_id: null, course_key: null, location: null,
    version: 1, created_at: '2026-11-13T12:00:00.000Z', updated_at: '2026-11-13T12:00:00.000Z',
    ...overrides,
  };
}

// Mirrors src-tauri/src/planner (model/commitment.rs, commands.rs, error.rs)
// over the core's commitments: the checks in the core's order, the Korean
// errors, versions, the Google appointment that is read-only, and every write
// moving the hours' version. Rules expand on Seoul's wall clock (UTC+9, no
// DST) for FREQ DAILY/WEEKLY/MONTHLY/YEARLY with INTERVAL, COUNT, UNTIL,
// BYDAY, BYMONTHDAY and WKST=MO; occurrences print as `.000Z`. It also wraps
// the calendar_export fixture.ts answers: while the extension is on (as the
// last snapshot said) it adds the occurrences and the planned blocks of open
// tasks that end after now and start within 366 days, the earliest 2,000.
// The kinds (DECISIONS D38) are checked as commitments.rs does: a plain
// appointment names no term or course, a class names a live term and is
// single here, an exam is single, and a timetable class (a class with a rule)
// keeps its times, rule, kind and term; the terms are the semester mock's.
async function mockPlannerCommitments(page: Page, options: PlannerFixtureOptions) {
  await page.addInitScript(({ options }: { options: PlannerFixtureOptions }) => {
    const fixture = (window as any).__plannerFixture;
    const next: (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => Promise<any> = fixture.invoke;
    const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value));
    const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
    const failNext: Record<string, any> = {};
    const failTimes: Record<string, number> = {};
    const commitments: any[] = copy(options.commitments ?? []).map((commitment: any) => ({ kind: 'appointment', term_id: null, course_key: null, location: null, ...commitment, deleted: false }));
    let sequence = 0;
    const nextId = () => `01937000-0000-7000-8000-${(0xc600 + ++sequence).toString(16).padStart(12, '0')}`;
    const stamp = () => new Date(Date.now()).toISOString();

    const error = (code: string, message: string, issues: { path: string; message: string }[] = []) => ({ code, message, issues });
    const invalid = (path: string, message: string) => error('validation_failed', message, [{ path, message }]);
    const STALE = '그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.';
    const MISSING = '약속을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.';
    const READ_ONLY = 'Google 캘린더에서 가져온 약속은 여기서 바꾸거나 지울 수 없습니다.';
    const AFTER_START = '끝나는 시각은 시작 시각보다 늦어야 합니다.';
    const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
    const INSTANT = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})$/;
    const MINUTE = 60_000;
    const DAY = 1_440 * MINUTE;
    const SEOUL = 540 * MINUTE;
    const iso = (ms: number) => new Date(ms).toISOString();
    const parsed = (text: unknown) => typeof text === 'string' && INSTANT.test(text) ? Date.parse(text) : NaN;
    const view = ({ deleted: _, ...commitment }: any) => copy(commitment);

    // The bounded RFC 5545 subset (crates/planner/recurrence rule.rs), or null for a rule it refuses.
    const ruleOf = (text: string) => {
      if (typeof text !== 'string' || text.length < 5 || text.length > 500) return null;
      const parts = new Map<string, string>();
      for (const part of text.toUpperCase().split(';')) {
        const [key, value, ...rest] = part.split('=');
        if (value === undefined || rest.length || parts.has(key)) return null;
        parts.set(key, value);
      }
      const freq = parts.get('FREQ') ?? '';
      if (!['DAILY', 'WEEKLY', 'MONTHLY', 'YEARLY'].includes(freq)) return null;
      if ([...parts.keys()].some((key) => !['FREQ', 'INTERVAL', 'COUNT', 'UNTIL', 'BYDAY', 'BYMONTHDAY', 'WKST'].includes(key))) return null;
      const interval = parts.has('INTERVAL') ? Number(parts.get('INTERVAL')) : 1;
      const count = parts.has('COUNT') ? Number(parts.get('COUNT')) : null;
      if (!Number.isInteger(interval) || interval < 1 || (count !== null && (!Number.isInteger(count) || count < 1)) || (count !== null && parts.has('UNTIL'))) return null;
      const untilText = parts.get('UNTIL');
      let until: number | null = null;
      if (untilText !== undefined) {
        const [year, month, day] = [untilText.slice(0, 4), untilText.slice(4, 6), untilText.slice(6, 8)].map(Number);
        // A date means the end of that day in Seoul.
        if (/^\d{8}$/.test(untilText)) until = Date.UTC(year, month - 1, day + 1) - SEOUL - 1;
        else if (/^\d{8}T\d{6}Z$/.test(untilText)) until = Date.UTC(year, month - 1, day, Number(untilText.slice(9, 11)), Number(untilText.slice(11, 13)), Number(untilText.slice(13, 15)));
        else return null;
      }
      const codes = ['MO', 'TU', 'WE', 'TH', 'FR', 'SA', 'SU'];
      const byDay = parts.has('BYDAY') ? parts.get('BYDAY')!.split(',').map((code) => codes.indexOf(code) + 1) : [];
      const byMonthDay = parts.has('BYMONTHDAY') ? parts.get('BYMONTHDAY')!.split(',').map(Number) : [];
      if (byDay.includes(0) || (byDay.length && freq !== 'WEEKLY')) return null;
      if (byMonthDay.some((day) => !Number.isInteger(day) || day < 1 || day > 31) || (byMonthDay.length && freq !== 'MONTHLY')) return null;
      if (parts.has('WKST') && parts.get('WKST') !== 'MO') return null;
      return { freq, interval, count, until, byDay, byMonthDay };
    };
    const checkRule = (text: string) => {
      const rule = ruleOf(text);
      if (!rule) throw invalid('/rrule', '반복 규칙을 확인해 주세요.');
      if (rule.count !== null && rule.count > 1000) throw invalid('/rrule', '반복 횟수는 1,000번까지 정할 수 있습니다.');
    };
    const checkTitle = (title: unknown) => {
      if (typeof title !== 'string' || [...title].length < 1 || [...title].length > 200) throw invalid('/title', '제목은 1자에서 200자까지 쓸 수 있습니다.');
    };
    const checkSource = (source: unknown) => {
      if (source !== undefined && !['manual', 'caldav', 'vikunja'].includes(source as string)) throw invalid('/source', '약속의 출처를 확인해 주세요.');
    };
    const checkStart = (start: number) => {
      if (Number.isNaN(start)) throw invalid('/start_at', '시작 시각을 확인해 주세요.');
      if (Date.now() - start > 10 * 366 * DAY) throw invalid('/start_at', '10년보다 더 전에 시작하는 약속은 만들 수 없습니다.');
    };
    const TIMETABLE_CLASS = '시간표 수업의 요일·시각과 학기는 바꿀 수 없습니다. 설정 › 학기의 시간표에서 바꿔 주세요.';
    // check_place: a place of 1 to 60 characters that is not blank, a course key of 1 to 64 characters without white space.
    const checkPlace = (location: unknown, courseKey: unknown) => {
      if (location !== undefined && location !== null && (typeof location !== 'string' || [...location].length < 1 || [...location].length > 60 || !location.trim())) {
        throw invalid('/location', '장소는 1자에서 60자까지 쓸 수 있고 빈칸만 쓸 수는 없습니다.');
      }
      if (courseKey !== undefined && courseKey !== null && (typeof courseKey !== 'string' || courseKey.length < 1 || courseKey.length > 64 || /\s/.test(courseKey))) {
        throw invalid('/course_key', '사이버캠퍼스 강좌 정보가 올바르지 않습니다. 강좌를 다시 골라 주세요.');
      }
    };
    // check_kind, then the term a class or an exam names is live (404 term).
    const checkKind = (kind: unknown, termId: string | null, courseKey: string | null, ruleWrittenHere: boolean) => {
      if (!['appointment', 'class', 'exam'].includes(kind as string)) throw invalid('/kind', '약속의 종류를 확인해 주세요.');
      if (kind === 'appointment' && termId !== null) throw invalid('/term_id', '학기는 수업이나 시험에만 정할 수 있습니다.');
      if (kind === 'appointment' && courseKey !== null) throw invalid('/course_key', '강좌는 수업이나 시험에만 연결할 수 있습니다.');
      if (kind === 'class' && termId === null) throw invalid('/term_id', '수업은 학기를 골라야 합니다.');
      if (kind === 'class' && ruleWrittenHere) throw invalid('/rrule', '매주 반복하는 수업은 설정 › 학기의 시간표에 넣어 주세요.');
      if (kind === 'exam' && ruleWrittenHere) throw invalid('/rrule', '시험은 반복할 수 없습니다.');
      if (termId !== null && fixture.liveTerm && !fixture.liveTerm(termId)) throw error('not_found', '학기를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.');
    };

    // The occurrences of an appointment that overlap [from, to), walking Seoul's days from its first.
    const expand = (commitment: any, from: number, to: number) => {
      const start = Date.parse(commitment.start_at);
      const length = Date.parse(commitment.end_at) - start;
      if (!commitment.rrule) return start < to && start + length > from ? [{ start_at: iso(start), end_at: iso(start + length) }] : [];
      const rule = ruleOf(commitment.rrule)!;
      const wall = new Date(start + SEOUL);
      const firstDay = Date.UTC(wall.getUTCFullYear(), wall.getUTCMonth(), wall.getUTCDate());
      const clock = start - (firstDay - SEOUL);
      const weekday = (day: number) => new Date(day).getUTCDay() || 7;
      const found: { start_at: string; end_at: string }[] = [];
      let matched = 0;
      for (let step = 0; step < 5000; step += 1) {
        const day = firstDay + step * DAY;
        const at = day - SEOUL + clock;
        if (at >= to || (rule.until !== null && at > rule.until)) break;
        const date = new Date(day);
        const months = (date.getUTCFullYear() - wall.getUTCFullYear()) * 12 + date.getUTCMonth() - wall.getUTCMonth();
        const selects = rule.freq === 'DAILY' ? step % rule.interval === 0
          : rule.freq === 'WEEKLY' ? Math.floor((step + weekday(firstDay) - 1) / 7) % rule.interval === 0
            && (rule.byDay.length ? rule.byDay.includes(weekday(day)) : weekday(day) === weekday(firstDay))
          : rule.freq === 'MONTHLY' ? months % rule.interval === 0
            && (rule.byMonthDay.length ? rule.byMonthDay.includes(date.getUTCDate()) : date.getUTCDate() === wall.getUTCDate())
          : months % (12 * rule.interval) === 0 && date.getUTCDate() === wall.getUTCDate();
        if (!selects) continue;
        matched += 1;
        if (rule.count !== null && matched > rule.count) break;
        if (at + length > from) found.push({ start_at: iso(at), end_at: iso(at + length) });
      }
      return found;
    };
    const live = () => commitments.filter((commitment) => !commitment.deleted);
    const find = (id: string) => {
      if (!UUID.test(id)) throw invalid('id', '고른 항목을 찾을 수 없습니다. 다시 골라 주세요.');
      const commitment = commitments.find((item) => item.id === id && !item.deleted);
      if (!commitment) throw error('not_found', MISSING);
      return commitment;
    };
    // Like commitments::update and delete: missing, then imported from Google, then stale.
    const writable = (id: string, expected: number) => {
      const commitment = find(id);
      if (commitment.source === 'google') throw error('illegal_transition', READ_ONLY);
      if (commitment.version !== expected) throw error('version_conflict', STALE);
      return commitment;
    };

    const commands = new Set(['planner_list_commitments', 'planner_create_commitment', 'planner_update_commitment', 'planner_delete_commitment']);
    const writes = new Set(['planner_create_commitment', 'planner_update_commitment', 'planner_delete_commitment']);
    const baseFailNext = fixture.failNext;
    fixture.failNext = (command: string, failure: any, times: number) => {
      if (!commands.has(command)) return baseFailNext(command, failure, times);
      failNext[command] = failure;
      failTimes[command] = times;
    };
    for (const [command, failure] of Object.entries(options.failNext ?? {})) if (commands.has(command)) fixture.failNext(command, failure, 1);
    fixture.commitmentState = () => live().map(view);
    // The semester mock writes timetable classes into the same appointments.
    fixture.commitmentRows = () => commitments;
    fixture.commitmentId = nextId;
    // The occurrences in [from, to) of the live appointments, of `ids` only when given (the conflict read, DECISIONS D47).
    fixture.commitmentOccurrences = (ids: string[] | null, from: number, to: number) =>
      live().filter((commitment) => !ids || ids.includes(commitment.id)).flatMap((commitment) => expand(commitment, from, to));
    // Another device changed an appointment: its version moves on, and so does the hours'; `deleted` removes it.
    fixture.changeCommitment = (id: string, changes: any) => {
      const commitment = commitments.find((item) => item.id === id);
      if (!commitment) return;
      Object.assign(commitment, copy(changes), { version: commitment.version + 1, updated_at: stamp() });
      fixture.changeAvailability({});
    };
    fixture.invoke = async (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => {
      if (!commands.has(command)) return next(command, args, extensions);
      if (options.delay) await wait(options.delay);
      const failure = failNext[command];
      if (failure) {
        failTimes[command] -= 1;
        if (failTimes[command] <= 0) { delete failNext[command]; delete failTimes[command]; }
        throw copy(failure);
      }
      if (writes.has(command) && !extensions.some((extension) => extension.id === 'planner' && extension.enabled)) {
        throw error('forbidden', '계획 확장 기능이 꺼져 있습니다.');
      }
      switch (command) {
        case 'planner_list_commitments': {
          const query = args.query ?? {};
          const [from, to] = [parsed(query.from), parsed(query.to)];
          if (Number.isNaN(from) || from % MINUTE) throw invalid('/from', '기간을 확인해 주세요.');
          if (Number.isNaN(to) || to % MINUTE) throw invalid('/to', '기간을 확인해 주세요.');
          if (to - from > 366 * DAY) throw invalid('/to', '기간은 366일까지 볼 수 있습니다.');
          const limit = Math.min(100, Math.max(1, query.limit ?? 20));
          const candidates = live().filter((commitment) => query.cursor === undefined || commitment.id > query.cursor)
            .sort((a, b) => a.id.localeCompare(b.id))
            .filter((commitment) => commitment.rrule || (Date.parse(commitment.start_at) < to && Date.parse(commitment.end_at) > from))
            .slice(0, limit);
          if (to <= from && candidates.some((commitment) => commitment.rrule)) throw invalid('/rrule', '기간의 끝은 시작보다 늦어야 합니다.');
          const items = candidates.map((commitment) => ({ ...view(commitment), occurrences: expand(commitment, from, to) }));
          if (items.reduce((sum, item) => sum + item.occurrences.length, 0) > 2000) throw invalid('/to', '기간 안의 약속이 너무 많습니다. 기간을 줄여 주세요.');
          return { items, next_cursor: items.length === limit ? items[items.length - 1].id : null };
        }
        case 'planner_create_commitment': {
          const input = args.commitment;
          checkSource(input.source);
          const start = parsed(input.start_at);
          checkStart(start);
          const end = parsed(input.end_at);
          if (Number.isNaN(end) || end <= start) throw invalid('/end_at', AFTER_START);
          if (input.rrule !== undefined && input.rrule !== null) checkRule(input.rrule);
          checkTitle(input.title);
          checkPlace(input.location, input.course_key);
          const kind = input.kind ?? 'appointment';
          checkKind(kind, input.term_id ?? null, input.course_key ?? null, Boolean(input.rrule));
          const at = stamp();
          const commitment = { id: nextId(), title: input.title, start_at: iso(start), end_at: iso(end), time_zone: input.time_zone, rrule: input.rrule ?? null,
            source: input.source ?? 'manual', kind, term_id: input.term_id ?? null, course_key: input.course_key ?? null, location: input.location ?? null,
            version: 1, created_at: at, updated_at: at, deleted: false };
          commitments.push(commitment);
          fixture.changeAvailability({});
          return view(commitment);
        }
        case 'planner_update_commitment': {
          const patch = args.patch ?? {};
          checkSource(patch.source);
          if (patch.rrule !== undefined && patch.rrule !== null) checkRule(patch.rrule);
          const start = patch.start_at === undefined ? null : parsed(patch.start_at);
          if (start !== null) checkStart(start);
          if (start !== null && patch.end_at !== undefined && !(parsed(patch.end_at) > start)) throw invalid('/end_at', AFTER_START);
          if (patch.title !== undefined) checkTitle(patch.title);
          checkPlace(patch.location, patch.course_key);
          const commitment = writable(args.id, args.expectedVersion);
          const timetableClass = commitment.kind === 'class' && commitment.rrule !== null;
          if (timetableClass) {
            for (const field of ['start_at', 'end_at', 'time_zone', 'rrule', 'kind', 'term_id']) {
              if (field in patch && patch[field] !== commitment[field]) throw invalid(`/${field}`, TIMETABLE_CLASS);
            }
          }
          const kind = patch.kind ?? commitment.kind;
          const term = 'term_id' in patch ? patch.term_id : commitment.term_id;
          const course = 'course_key' in patch ? patch.course_key : commitment.course_key;
          const rule = 'rrule' in patch ? patch.rrule : commitment.rrule;
          checkKind(kind, term, course, !timetableClass && rule !== null);
          const from = start ?? Date.parse(commitment.start_at);
          const end = patch.end_at === undefined ? Date.parse(commitment.end_at) : parsed(patch.end_at);
          if (Number.isNaN(end)) throw invalid('/end_at', '끝나는 시각을 확인해 주세요.');
          if (end <= from) throw invalid('/end_at', AFTER_START);
          Object.assign(commitment, {
            title: patch.title ?? commitment.title, start_at: iso(from), end_at: iso(end), time_zone: patch.time_zone ?? commitment.time_zone,
            rrule: 'rrule' in patch ? patch.rrule : commitment.rrule, source: patch.source ?? commitment.source, kind, term_id: term, course_key: course,
            location: 'location' in patch ? patch.location : commitment.location, version: commitment.version + 1, updated_at: stamp(),
          });
          fixture.changeAvailability({});
          return view(commitment);
        }
        case 'planner_delete_commitment': {
          const commitment = writable(args.id, args.expectedVersion);
          Object.assign(commitment, { deleted: true, version: commitment.version + 1, updated_at: stamp() });
          fixture.changeAvailability({});
          return null;
        }
        default: throw `테스트에서 예상하지 않은 명령: ${command}`;
      }
    };

    // calendar_export: fixture.ts counts the todos and deadlines; the planner's part is added here.
    const internals = (window as any).__TAURI_INTERNALS__;
    let extensions: { id: string; enabled: boolean }[] = [];
    if (!internals) return;
    const invoke = internals.invoke;
    internals.invoke = async (command: string, args: any = {}, invokeOptions?: unknown) => {
      if (command !== 'calendar_export') {
        const result = await invoke(command, args, invokeOptions);
        if ((command === 'get_snapshot' || command === 'set_extension') && Array.isArray(result?.extensions)) extensions = result.extensions;
        return result;
      }
      let counted: { todos: number; deadlines: number } = { todos: 0, deadlines: 0 };
      let refusal: unknown = null;
      try { counted = await invoke(command, args, invokeOptions); } catch (reason) { refusal = reason; }
      if (!extensions.some((extension) => extension.id === 'planner' && extension.enabled)) {
        if (refusal !== null) throw refusal;
        return { ...counted, commitments: 0, blocks: 0 };
      }
      const now = Date.now();
      const until = now + 366 * DAY;
      const open = new Set(fixture.state().tasks.filter((task: any) => task.status !== 'done').map((task: any) => task.id));
      const starts = [
        ...live().flatMap((commitment) => expand(commitment, now, until)).map((occurrence) => ({ kind: 'commitment', at: Date.parse(occurrence.start_at) })),
        ...fixture.planState().blocks.filter((block: any) => block.status === 'planned' && open.has(block.task_id)
          && Date.parse(block.end_at) > now && Date.parse(block.start_at) < until).map((block: any) => ({ kind: 'block', at: Date.parse(block.start_at) })),
      ].sort((a, b) => a.at - b.at).slice(0, 2000);
      const result = { ...counted, commitments: starts.filter((item) => item.kind === 'commitment').length, blocks: starts.filter((item) => item.kind === 'block').length };
      if (!result.todos && !result.deadlines && !result.commitments && !result.blocks) throw '내보낼 할 일, 마감, 약속이나 블록이 없습니다.';
      return result;
    };
  }, { options });
}

/** The live appointments the mocked backend holds. */
export async function plannerCommitments(page: Page): Promise<PlannerCommitment[]> {
  return page.evaluate(() => (window as any).__plannerFixture.commitmentState());
}

/** Another device changed an appointment (its version and the hours' move on); `deleted: true` removes it. */
export async function changePlannerCommitment(page: Page, id: string, changes: Partial<PlannerCommitment> & { deleted?: boolean }) {
  await page.evaluate(({ id, changes }) => (window as any).__plannerFixture.changeCommitment(id, changes), { id, changes });
}

// ---- Notes: planner_list_notes, planner_get_note, planner_create_note,
// planner_update_note, planner_delete_note, planner_add_note_link,
// planner_remove_note_link, planner_list_note_ai_usage and
// planner_promote_task_description ----

type PlannerNote = import('../../src/lib/types').PlannerNote;
type PlannerNoteLink = import('../../src/lib/types').PlannerNoteLink;
type PlannerNoteAiUsage = import('../../src/lib/types').PlannerNoteAiUsage;

export interface PlannerFixtureOptions {
  /** The notes the backend starts with; links name live goals, folders or tasks, `title` is filled in by the mock. */
  notes?: PlannerNote[];
  /** AI usage records, each with the note it belongs to; listed newest first, `stale` worked out by the mock. */
  noteUsage?: (Omit<PlannerNoteAiUsage, 'stale'> & { note_id: string })[];
}

/** A note as the backend returns it; the id and times are fixed unless given. */
export function plannerNote(overrides: Partial<PlannerNote> = {}): PlannerNote {
  return {
    id: '01937000-0000-7000-8000-00000000a001', title: '자료 정리', body_md: '', sensitivity: 'P2', llm_allowed: false, source: 'manual',
    source_task_id: null, links: [], version: 1, created_at: '2026-11-20T12:00:00.000Z', updated_at: '2026-11-20T12:00:00.000Z', ...overrides,
  };
}

/** An AI usage record of `note_id`; fixed unless given. */
export function plannerNoteUsage(note_id: string, overrides: Partial<Omit<PlannerNoteAiUsage, 'stale'>> = {}): Omit<PlannerNoteAiUsage, 'stale'> & { note_id: string } {
  return {
    note_id, id: '01937000-0000-7000-8000-00000000a801', agent_run_id: '01937000-0000-7000-8000-00000000a901', purpose: 'decomposition',
    prompt_id_version: 'decomposition@v4', status: 'succeeded', provider: 'api.deepseek.com', model: 'deepseek-chat', document_version: 1,
    body_hash: 'a'.repeat(64), section_hashes: ['b'.repeat(16)], sent_bytes: 2_048, created_at: '2026-11-21T03:00:00.000Z', ...overrides,
  };
}

// Mirrors src-tauri/src/planner (model/note.rs, error.rs) over the core's
// notes use-cases (crates/planner/app/src/notes.rs): each check in the core's
// order with the Korean errors, versions that every change (a link too) moves,
// soft deletion, one live promoted note per task and writes refused while the
// planner is off; reads work either way. Search splits the query as
// search_terms does (NFKC, lower case, letters and digits, eight terms of at
// most 64) and finds each term anywhere in the title or the body, as the
// trigram index and LIKE do; matches order by the terms found in the title,
// then the latest change (the core's bm25 step in between is not mocked).
// Link titles come from the other mocks' goals, folders and live tasks.
// failPlannerNext reaches these commands too.
async function mockPlannerNotes(page: Page, options: PlannerFixtureOptions) {
  await page.addInitScript(({ options }: { options: PlannerFixtureOptions }) => {
    const fixture = (window as any).__plannerFixture;
    const next: (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => Promise<any> = fixture.invoke;
    const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value));
    const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
    const COMMANDS = new Set(['planner_list_notes', 'planner_get_note', 'planner_create_note', 'planner_update_note', 'planner_delete_note',
      'planner_add_note_link', 'planner_remove_note_link', 'planner_list_note_ai_usage', 'planner_promote_task_description']);
    const READS = new Set(['planner_list_notes', 'planner_get_note', 'planner_list_note_ai_usage']);
    const failNext: Record<string, PlannerError> = Object.fromEntries(Object.entries(options.failNext ?? {}).filter(([command]) => COMMANDS.has(command)));
    const failTimes: Record<string, number> = {};
    type Link = Omit<PlannerNoteLink, 'title'>;
    type Note = Omit<PlannerNote, 'links'> & { links: Link[]; deleted: boolean };
    const notes: Note[] = copy(options.notes ?? []).map((note) => ({ ...note, links: note.links.map(({ title: _, ...link }) => link), deleted: false }));
    const usage = copy(options.noteUsage ?? []);
    let sequence = 0;
    // 10:00 in Seoul on 2026-11-24, the day the notes spec fixes, so a write reads as today's latest.
    let clock = Date.parse('2026-11-24T01:00:00.000Z');
    const now = () => new Date(clock += 1000).toISOString();
    const nextId = () => `01937000-0000-7000-8000-${(0xa100 + ++sequence).toString(16).padStart(12, '0')}`;

    const error = (code: string, message: string, issues: { path: string; message: string }[] = []) => ({ code, message, issues });
    const invalid = (path: string, message: string) => error('validation_failed', message, [{ path, message }]);
    const STALE = '그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.';
    const MISSING = '노트를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.';
    const GONE: Record<string, string> = {
      goal: '목표를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.',
      project: '폴더를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.',
      task: '할 일을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.',
    };
    const KINDS = ['goal', 'project', 'task'];
    const length = (text: string) => [...text].length;

    // The target's title now: null for a goal or task that is gone; a folder is never deleted.
    const titleOf = (kind: string, id: string): string | null | undefined => {
      if (kind === 'goal') return (fixture.intakeState?.().goals ?? []).find((goal: { id: string }) => goal.id === id)?.title ?? null;
      if (kind === 'project') return (fixture.projectState?.() ?? []).find((project: { id: string }) => project.id === id)?.title;
      return fixture.state().tasks.find((task: { id: string }) => task.id === id)?.title ?? null;
    };
    const exists = (kind: string, id: string) => {
      const title = titleOf(kind, id);
      return title !== null && title !== undefined;
    };
    const view = ({ deleted: _, ...note }: Note): PlannerNote => copy({
      ...note, links: note.links.map((link) => ({ ...link, title: titleOf(link.target_kind, link.target_id) ?? null })),
    });
    const live = (id: string) => notes.find((note) => note.id === id && !note.deleted);
    // notes::current: the live note (404), then its version (412).
    const current = (id: string, expected: number) => {
      const note = live(id);
      if (!note) throw error('not_found', MISSING);
      if (note.version !== expected) throw error('version_conflict', STALE);
      return note;
    };
    // ensure_note_content: the fields given, title before body.
    const checkContent = (title: unknown, body: unknown) => {
      if (title !== undefined) {
        if (typeof title !== 'string' || !title.trim()) throw invalid('/title', '제목을 입력해 주세요.');
        if (length(title) > 200) throw invalid('/title', '제목은 200자까지 쓸 수 있습니다.');
      }
      if (body !== undefined && body !== null && length(String(body)) > 65_536) throw invalid('/body_md', '본문은 65,536자까지 쓸 수 있습니다.');
    };
    const checkKind = (path: string, kind: unknown) => {
      if (!KINDS.includes(String(kind))) throw invalid(path, '연결할 항목의 종류를 확인해 주세요.');
    };
    // app::notes::search_terms.
    const termsOf = (query: string) => {
      const terms: string[] = [];
      for (const token of query.normalize('NFKC').toLowerCase().split(/[^\p{Alphabetic}\p{N}]+/u)) {
        if (!token) continue;
        const term = [...token].slice(0, 64).join('');
        if (!terms.includes(term)) terms.push(term);
        if (terms.length === 8) break;
      }
      return terms;
    };
    const paged = (items: unknown[], query: { cursor?: string; limit?: number }) => {
      const limit = Math.min(100, Math.max(1, query.limit ?? 20));
      const start = query.cursor ? Number(query.cursor) : 0;
      return { items: items.slice(start, start + limit), next_cursor: start + limit < items.length ? String(start + limit) : null };
    };
    const latest = (a: Note, b: Note) => b.updated_at.localeCompare(a.updated_at) || b.id.localeCompare(a.id);
    const bump = (note: Note) => Object.assign(note, { version: note.version + 1, updated_at: now() });

    fixture.noteState = () => notes.filter((note) => !note.deleted).map(view);
    // Another device changed a note: its version moves on; `deleted` removes it.
    fixture.changeNote = (id: string, changes: Partial<PlannerNote> & { deleted?: boolean }) => {
      const note = notes.find((item) => item.id === id);
      if (note) bump(Object.assign(note, copy(changes)));
    };
    const failOthers = fixture.failNext;
    fixture.failNext = (command: string, failure: PlannerError, times: number) => {
      if (!COMMANDS.has(command)) return failOthers(command, failure, times);
      failNext[command] = failure;
      failTimes[command] = times;
    };
    fixture.invoke = async (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => {
      if (!COMMANDS.has(command)) return next(command, args, extensions);
      if (options.delay) await wait(options.delay);
      const failure = failNext[command];
      if (failure) {
        failTimes[command] = (failTimes[command] ?? 1) - 1;
        if (failTimes[command] <= 0) {
          delete failNext[command];
          delete failTimes[command];
        }
        throw copy(failure);
      }
      if (!READS.has(command) && !extensions.some((extension) => extension.id === 'planner' && extension.enabled)) {
        throw error('forbidden', '계획 확장 기능이 꺼져 있습니다.');
      }
      switch (command) {
        case 'planner_list_notes': {
          const query = args.query ?? {};
          if (query.target_kind !== undefined) checkKind('/target_kind', query.target_kind);
          if ((query.target_kind === undefined) !== (query.target_id === undefined)) {
            throw invalid('/target_id', '연결 대상의 종류와 항목을 함께 골라 주세요.');
          }
          let found = notes.filter((note) => !note.deleted && (query.target_kind === undefined
            || note.links.some((link) => link.target_kind === query.target_kind && link.target_id === query.target_id)));
          if (query.q !== undefined) {
            if (length(query.q) < 1 || length(query.q) > 200) throw invalid('/q', '검색어는 1자에서 200자까지 쓸 수 있습니다.');
            const terms = termsOf(query.q);
            const hits = (note: Note) => terms.filter((term) => note.title.toLowerCase().includes(term)).length;
            found = terms.length ? found.filter((note) => terms.every((term) => `${note.title}\n${note.body_md}`.toLowerCase().includes(term))) : [];
            return paged(found.sort((a, b) => hits(b) - hits(a) || latest(a, b)).map(view), query);
          }
          return paged(found.sort(latest).map(view), query);
        }
        case 'planner_get_note': {
          const note = live(args.id);
          if (!note) throw error('not_found', MISSING);
          return view(note);
        }
        case 'planner_create_note': {
          const input = args.note ?? {};
          (input.links ?? []).forEach((link: { target_kind: string }, index: number) => checkKind(`/links/${index}/target_kind`, link.target_kind));
          checkContent(input.title, input.body_md);
          const links: { target_kind: PlannerNoteLink['target_kind']; target_id: string }[] = input.links ?? [];
          if (links.length > 50) throw invalid('/links', '노트 하나에는 50개까지 연결할 수 있습니다.');
          const at = now();
          const made: Link[] = [];
          for (const link of links) {
            if (made.some((item) => item.target_kind === link.target_kind && item.target_id === link.target_id)) throw invalid('/links', '같은 항목을 두 번 연결할 수 없습니다.');
            if (!exists(link.target_kind, link.target_id)) throw error('not_found', GONE[link.target_kind]);
            made.push({ id: nextId(), target_kind: link.target_kind, target_id: link.target_id, created_at: at });
          }
          const note: Note = {
            id: nextId(), title: input.title, body_md: input.body_md ?? '', sensitivity: input.sensitivity ?? 'P2', llm_allowed: input.llm_allowed ?? false,
            source: 'manual', source_task_id: null, links: made, version: 1, created_at: at, updated_at: at, deleted: false,
          };
          notes.push(note);
          return view(note);
        }
        case 'planner_update_note': {
          const patch = args.patch ?? {};
          checkContent(patch.title, patch.body_md);
          const note = current(args.id, args.expectedVersion);
          const fields = ['title', 'body_md', 'sensitivity', 'llm_allowed'].filter((key) => patch[key] !== undefined);
          if (!fields.length) return view(note);
          for (const key of fields) (note as any)[key] = patch[key];
          return view(bump(note));
        }
        case 'planner_delete_note': {
          const note = current(args.id, args.expectedVersion);
          bump(note).deleted = true;
          return null;
        }
        case 'planner_add_note_link': {
          const link = args.link ?? {};
          checkKind('/target_kind', link.target_kind);
          const note = current(args.id, args.expectedVersion);
          if (!exists(link.target_kind, link.target_id)) throw error('not_found', GONE[link.target_kind]);
          if (note.links.length >= 50) throw invalid('/target_id', '노트 하나에는 50개까지 연결할 수 있습니다.');
          if (note.links.some((item) => item.target_kind === link.target_kind && item.target_id === link.target_id)) throw invalid('/target_id', '이미 연결한 항목입니다.');
          const at = now();
          note.links.push({ id: nextId(), target_kind: link.target_kind as PlannerNoteLink['target_kind'], target_id: link.target_id, created_at: at });
          return view(bump(note));
        }
        case 'planner_remove_note_link': {
          const note = current(args.id, args.expectedVersion);
          if (!note.links.some((link) => link.id === args.linkId)) throw error('not_found', '연결을 찾을 수 없습니다. 노트를 다시 불러와 주세요.');
          note.links = note.links.filter((link) => link.id !== args.linkId);
          return view(bump(note));
        }
        case 'planner_list_note_ai_usage': {
          const note = live(args.id);
          if (!note) throw error('not_found', MISSING);
          const items = usage.filter((item) => item.note_id === note.id)
            .sort((a, b) => b.created_at.localeCompare(a.created_at) || b.id.localeCompare(a.id))
            .map(({ note_id: _, ...item }) => ({ ...item, stale: item.document_version < note.version }));
          return paged(items, args.query ?? {});
        }
        default: {
          // promote_task_description: the task (404), its version (412), a live promoted note (409), a description (422).
          const task = fixture.state().tasks.find((item: { id: string }) => item.id === args.id);
          if (!task) throw error('not_found', GONE.task);
          if (task.version !== args.expectedVersion) throw error('version_conflict', STALE);
          if (notes.some((note) => !note.deleted && note.source === 'task_description' && note.source_task_id === task.id)) {
            throw error('illegal_transition', '이 할 일의 설명은 이미 노트로 옮겼습니다. 그 노트를 고쳐 주세요.');
          }
          if (!task.description?.trim()) throw invalid('/description', '옮길 설명이 없습니다. 할 일에 설명을 먼저 적어 주세요.');
          const at = now();
          const id = nextId();
          const note: Note = {
            id, title: [...task.title.trim()].slice(0, 200).join('') || 'Task description', body_md: [...task.description].slice(0, 65_536).join(''),
            sensitivity: 'P2', llm_allowed: false, source: 'task_description', source_task_id: task.id,
            links: [{ id: nextId(), target_kind: 'task', target_id: task.id, created_at: at }], version: 1, created_at: at, updated_at: at, deleted: false,
          };
          notes.push(note);
          return view(note);
        }
      }
    };
  }, { options });
}

/** What the mocked backend holds of notes: every live note with its links. */
export async function plannerNoteState(page: Page): Promise<PlannerNote[]> {
  return page.evaluate(() => (window as any).__plannerFixture.noteState());
}

/** Changes a note behind the screen's back, as another device would; its version moves on; `deleted` removes it. */
export async function changePlannerNote(page: Page, id: string, changes: Partial<PlannerNote> & { deleted?: boolean }) {
  await page.evaluate(({ id, changes }) => (window as any).__plannerFixture.changeNote(id, changes), { id, changes });
}


// ---- 내 패턴: planner_get_estimation_profile, planner_update_estimation_feedback
// and planner_reset_estimation ----

type PlannerEstimationItem = import('../../src/lib/types').PlannerEstimationItem;
type PlannerEstimationProfile = import('../../src/lib/types').PlannerEstimationProfile;

/** A learning sample as the backend keeps it: what one review left. */
export type PlannerEstimationSample = Pick<PlannerEstimationItem, 'feedback_id' | 'task_id' | 'template_id' | 'task_kind' | 'estimated_p50' | 'actual_focus_min' | 'excluded' | 'created_at' | 'version'>;

export interface PlannerFixtureOptions {
  /** The learning samples the backend starts with, in any order; each mocked review adds one. */
  estimation?: PlannerEstimationSample[];
}

/** A learning sample; fixed unless given (a task made on the 할 일 page: no template, no step kind). */
export function plannerEstimationSample(overrides: Partial<PlannerEstimationSample> = {}): PlannerEstimationSample {
  return {
    feedback_id: '01937000-0000-7000-8000-00000000f001', task_id: '01937000-0000-7000-8000-0000000000a1', template_id: null, task_kind: null,
    estimated_p50: 60, actual_focus_min: 75, excluded: false, created_at: '2026-11-20T03:00:00.000Z', version: 1, ...overrides,
  };
}

// Mirrors src-tauri/src/planner (model/estimation.rs, error.rs) over the
// core's estimation (crates/planner/domain/src/estimation.rs,
// crates/planner/app/src/estimation.rs): the profile is worked out from the
// samples as classify_samples and the group corrections do (the latest usable
// sample of each task that is not excluded is its candidate; leave-one-out z
// within its most specific group once three others are there, a spread floor
// of 0.1 and 2.5 as the outlier line; template and step-kind groups of the
// counted samples, shrunk by k = 5; the `all` group is not listed). Task
// titles come from the base mock's live tasks. An exclusion takes the
// sample's version (412, 404 for one forgotten) and moves it on; a reset
// forgets samples, and a reset of all of them puts every task's current
// estimate back to its base. A mocked review (planner_review_session) leaves a
// sample without a template or kind. Writes are refused while the planner is
// off; failPlannerNext reaches these commands too.
async function mockPlannerEstimation(page: Page, options: PlannerFixtureOptions) {
  await page.addInitScript(({ options }: { options: PlannerFixtureOptions }) => {
    const fixture = (window as any).__plannerFixture;
    const next: (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => Promise<any> = fixture.invoke;
    const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value));
    const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
    const COMMANDS = new Set(['planner_get_estimation_profile', 'planner_update_estimation_feedback', 'planner_reset_estimation']);
    const failNext: Record<string, PlannerError> = Object.fromEntries(Object.entries(options.failNext ?? {}).filter(([command]) => COMMANDS.has(command)));
    const failTimes: Record<string, number> = {};
    let rows: PlannerEstimationSample[] = copy(options.estimation ?? []);
    let sequence = 0;
    const nextId = () => `01937000-0000-7000-8000-${(0xf100 + ++sequence).toString(16).padStart(12, '0')}`;

    const error = (code: string, message: string, issues: { path: string; message: string }[] = []) => ({ code, message, issues });
    const invalid = (path: string, message: string) => error('validation_failed', message, [{ path, message }]);
    const STALE = '그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.';
    const K = 5;
    const Z = 2.5;
    const Z90 = 1.2815515655446004;
    const usable = (row: PlannerEstimationSample) => row.estimated_p50 > 0 && row.actual_focus_min > 0;
    const logRatio = (row: PlannerEstimationSample) => Math.log(row.actual_focus_min / row.estimated_p50);
    const reference = (row: PlannerEstimationSample) => row.template_id ? `template:${row.template_id}` : row.task_kind ? `kind:${row.task_kind}` : 'all';

    // classify_samples, oldest first.
    const classify = () => {
      const ordered = [...rows].sort((a, b) => Date.parse(a.created_at) - Date.parse(b.created_at) || a.feedback_id.localeCompare(b.feedback_id));
      const slot = new Map<string, number>();
      const candidates: PlannerEstimationSample[] = [];
      for (const row of ordered) {
        if (row.excluded || !usable(row)) continue;
        if (slot.has(row.task_id)) candidates[slot.get(row.task_id)!] = row;
        else {
          slot.set(row.task_id, candidates.length);
          candidates.push(row);
        }
      }
      const sums = new Map<string, { count: number; sum: number; squares: number }>();
      for (const row of candidates) {
        const sum = sums.get(reference(row)) ?? { count: 0, sum: 0, squares: 0 };
        sums.set(reference(row), { count: sum.count + 1, sum: sum.sum + logRatio(row), squares: sum.squares + logRatio(row) ** 2 });
      }
      return ordered.map((row) => {
        const candidate = slot.has(row.task_id) && candidates[slot.get(row.task_id)!] === row;
        let z = 0;
        const sum = sums.get(reference(row));
        if (candidate && sum && sum.count - 1 >= 3) {
          const others = sum.count - 1;
          const value = logRatio(row);
          const mean = (sum.sum - value) / others;
          const variance = Math.max(0, (sum.squares - value * value - others * mean * mean) / (others - 1));
          z = (value - mean) / Math.max(Math.sqrt(variance), 0.1);
          if (!Number.isFinite(z)) z = 0;
        }
        const quality = !usable(row) || Math.abs(z) > Z ? 'outlier' as const : 'ok' as const;
        return { row, ratio: usable(row) ? row.actual_focus_min / row.estimated_p50 : 0, z, quality, counted: candidate && quality === 'ok' };
      });
    };
    const profile = (): PlannerEstimationProfile => {
      const classified = classify();
      const groups = new Map<string, { dimension: 'template' | 'kind'; template_id: string | null; task_kind: any; values: number[] }>();
      for (const sample of classified.filter((item) => item.counted)) {
        const { row } = sample;
        const keys: [string, 'template' | 'kind'][] = [];
        if (row.template_id) keys.push([`template:${row.template_id}`, 'template']);
        if (row.task_kind) keys.push([`kind:${row.task_kind}`, 'kind']);
        for (const [key, dimension] of keys) {
          const group = groups.get(key) ?? { dimension, template_id: dimension === 'template' ? row.template_id : null, task_kind: dimension === 'kind' ? row.task_kind : null, values: [] };
          group.values.push(logRatio(row));
          groups.set(key, group);
        }
      }
      const { tasks } = fixture.state();
      const counted = classified.filter((item) => item.counted).length;
      return {
        generated_at: new Date(Date.now()).toISOString(), sample_count: counted, confidence: counted ? counted / (counted + K) : 0, shrinkage_k: K, outlier_z_threshold: Z,
        groups: [...groups.entries()].sort(([a], [b]) => a.localeCompare(b)).map(([key, group]) => {
          const n = group.values.length;
          const mean = group.values.reduce((sum, value) => sum + value, 0) / n;
          const spread = n < 2 ? 0 : Math.sqrt(group.values.reduce((sum, value) => sum + (value - mean) ** 2, 0) / (n - 1));
          const weight = n / (n + K);
          const shrunk = mean * weight;
          return {
            dimension: group.dimension, key, template_id: group.template_id, task_kind: group.task_kind,
            stats: { sample_count: n, log_ratio_mean: mean, log_ratio_std_dev: spread, p50_ratio: Math.exp(shrunk), p90_ratio: Math.exp(shrunk + Z90 * spread * Math.sqrt(weight)) },
            sample_count: n, confidence: weight,
          };
        }),
        items: [...classified].reverse().map(({ row, ratio, z, quality }) => ({
          ...copy(row), task_title: tasks.find((task: { id: string }) => task.id === row.task_id)?.title ?? null, ratio, z_score: z, quality,
        })),
      };
    };

    fixture.estimationState = () => copy(rows);
    // Another device changed a sample: its version moves on; `deleted` forgets it.
    fixture.changeEstimation = (id: string, changes: Partial<PlannerEstimationSample> & { deleted?: boolean }) => {
      const row = rows.find((item) => item.feedback_id === id);
      if (!row) return;
      if (changes.deleted) rows = rows.filter((item) => item !== row);
      else Object.assign(row, copy(changes), { version: row.version + 1 });
    };
    const failOthers = fixture.failNext;
    fixture.failNext = (command: string, failure: PlannerError, times: number) => {
      if (!COMMANDS.has(command)) return failOthers(command, failure, times);
      failNext[command] = failure;
      failTimes[command] = times;
    };
    fixture.invoke = async (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => {
      if (command === 'planner_review_session') {
        const feedback = await next(command, args, extensions);
        rows.push({
          feedback_id: nextId(), task_id: feedback.task_id, template_id: null, task_kind: null, estimated_p50: feedback.estimated_p50,
          actual_focus_min: feedback.actual_focus_min, excluded: false, created_at: new Date(Date.now()).toISOString(), version: 1,
        });
        return feedback;
      }
      if (!COMMANDS.has(command)) return next(command, args, extensions);
      if (options.delay) await wait(options.delay);
      const failure = failNext[command];
      if (failure) {
        failTimes[command] = (failTimes[command] ?? 1) - 1;
        if (failTimes[command] <= 0) {
          delete failNext[command];
          delete failTimes[command];
        }
        throw copy(failure);
      }
      if (command !== 'planner_get_estimation_profile' && !extensions.some((extension) => extension.id === 'planner' && extension.enabled)) {
        throw error('forbidden', '계획 확장 기능이 꺼져 있습니다.');
      }
      switch (command) {
        case 'planner_get_estimation_profile': return profile();
        case 'planner_update_estimation_feedback': {
          const row = rows.find((item) => item.feedback_id === args.id);
          if (!row) throw error('not_found', '학습에 쓴 기록을 찾을 수 없습니다. 내 패턴을 다시 불러와 주세요.');
          if (row.version !== args.expectedVersion) throw error('version_conflict', STALE);
          Object.assign(row, { excluded: Boolean(args.patch.excluded), version: row.version + 1 });
          return profile().items.find((item) => item.feedback_id === row.feedback_id);
        }
        default: {
          // reset: the scope (422), a template's samples or all of them.
          const reset = args.reset ?? {};
          if (reset.scope !== 'all' && reset.scope !== 'template') throw invalid('/scope', '초기화할 범위를 확인해 주세요.');
          if (reset.scope === 'template') {
            if (!reset.template_id) throw invalid('/template_id', '초기화할 틀을 골라 주세요.');
            if (!rows.some((row) => row.template_id === reset.template_id)) throw invalid('/template_id', '고른 틀을 찾을 수 없습니다. 다시 골라 주세요.');
            rows = rows.filter((row) => row.template_id !== reset.template_id);
          } else {
            rows = [];
            fixture.restoreBaseEstimates();
          }
          return profile();
        }
      }
    };
  }, { options });
}

/** The learning samples the mocked backend holds, as kept (not classified). */
export async function plannerEstimationState(page: Page): Promise<PlannerEstimationSample[]> {
  return page.evaluate(() => (window as any).__plannerFixture.estimationState());
}

/** Changes a learning sample behind the screen's back, as another device would; its version moves on; `deleted` forgets it. */
export async function changePlannerEstimation(page: Page, id: string, changes: Partial<PlannerEstimationSample> & { deleted?: boolean }) {
  await page.evaluate(({ id, changes }) => (window as any).__plannerFixture.changeEstimation(id, changes), { id, changes });
}


// ---- 말로 적기: planner_parse_tasks, planner_parse_commitments and
// planner_cancel_parse ----

type PlannerTaskDraft = import('../../src/lib/types').PlannerTaskDraft;
type PlannerCommitmentDraft = import('../../src/lib/types').PlannerCommitmentDraft;

/** What one read answers: drafts and what was not read, or a rejection; `hold` keeps it waiting until it is cancelled or released. */
export type PlannerCaptureAnswer = ({ drafts: (PlannerTaskDraft | PlannerCommitmentDraft)[]; leftover?: string } | { error: PlannerError }) & { hold?: boolean };

/** A read the mocked backend took: its command, note and request id, and how it ended. */
export interface PlannerCaptureRead { command: string; text: string; requestId: string; time_zone?: string; outcome: 'pending' | 'answered' | 'failed' | 'cancelled' }

export interface PlannerFixtureOptions {
  /** The answers of the reads sent, in turn, both kinds alike; once they run out a read finds nothing. */
  captures?: PlannerCaptureAnswer[];
}

/** A task draft as the backend offers it; no due unless given. */
export function plannerTaskDraft(overrides: Partial<PlannerTaskDraft> = {}): PlannerTaskDraft {
  return { title: '보고서 초안', due_at: null, due_date: null, notes: [], ...overrides };
}

/** An appointment draft as the backend offers it; once, 2026-12-01 15:00–16:00 in Seoul unless given. */
export function plannerCommitmentDraft(overrides: Partial<PlannerCommitmentDraft> = {}): PlannerCommitmentDraft {
  return {
    title: '치과', time_zone: 'Asia/Seoul', date: '2026-12-01', rrule: null, start_at: '2026-12-01T06:00:00.000Z', end_at: '2026-12-01T07:00:00.000Z', notes: [],
    ...overrides,
  };
}

// Mirrors src-tauri/src/planner (capture.rs, model/capture.rs, error.rs; B14):
// a read is refused while the planner is off (403), then for its request id
// and its note (422 `/text`, before anything about the AI 도우미), then, while
// the AI 도우미 is not ready (assistant-fixture.ts's status, the extension off
// without that mock), 503 `llm_unavailable` naming what to set; such a read
// sends nothing and is not recorded. A read sent takes the next answer.
// planner_cancel_parse stops a held read, which then fails as the backend's
// does (503 "읽기를 취소했습니다."); one for no read in flight does nothing.
// failPlannerNext reaches these commands too.
async function mockPlannerCapture(page: Page, options: PlannerFixtureOptions) {
  await page.addInitScript(({ options }: { options: PlannerFixtureOptions }) => {
    const fixture = (window as any).__plannerFixture;
    const next: (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => Promise<any> = fixture.invoke;
    const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value));
    const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
    const COMMANDS = new Set(['planner_parse_tasks', 'planner_parse_commitments', 'planner_cancel_parse']);
    const failNext: Record<string, PlannerError> = Object.fromEntries(Object.entries(options.failNext ?? {}).filter(([command]) => COMMANDS.has(command)));
    const failTimes: Record<string, number> = {};
    const answers: PlannerCaptureAnswer[] = copy(options.captures ?? []);
    const reads: PlannerCaptureRead[] = [];
    // Held reads by request id: release lets one answer, cancel stops it.
    const held = new Map<string, { release: () => void; cancel: () => void }>();

    const error = (code: string, message: string, issues: { path: string; message: string }[] = []) => ({ code, message, issues });
    const invalid = (path: string, message: string) => error('validation_failed', message, [{ path, message }]);
    // PlannerError::capture_manual, by what assistant_status says keeps AI manual.
    const manual = (blocked: string | null, command: string) => {
      const byHand = command === 'planner_parse_tasks' ? '할 일을 직접 적어 주세요' : '약속을 직접 적어 주세요';
      switch (blocked) {
        case 'extension_off': return `AI 도우미가 꺼져 있습니다. ${byHand}.`;
        case 'no_address': case 'no_model': return `AI 도우미의 주소와 모델을 먼저 저장해 주세요. 지금은 ${byHand}.`;
        case 'no_key_store': return `이 기기에는 API 키를 둘 보안 저장소가 없어 AI 도우미를 쓸 수 없습니다. ${byHand}.`;
        case 'no_key': return `AI 도우미의 API 키를 먼저 저장해 주세요. 지금은 ${byHand}.`;
        case 'no_consent': return `AI 도우미로 메모를 보내는 데 아직 동의하지 않았습니다. 설정 › AI 도우미에서 동의하거나 ${byHand}.`;
        case 'budget_off': return `AI 예산이 0달러로 정해져 있어 AI 도우미를 쓰지 않습니다. ${byHand}.`;
        default: return `AI 도우미 설정을 읽지 못했습니다. 잠시 뒤 다시 시도하거나 ${byHand}.`;
      }
    };

    const failOthers = fixture.failNext;
    fixture.failNext = (command: string, failure: PlannerError, times: number) => {
      if (!COMMANDS.has(command)) return failOthers(command, failure, times);
      failNext[command] = failure;
      failTimes[command] = times;
    };
    fixture.captureState = () => copy(reads);
    fixture.releaseCapture = () => {
      for (const [id, hold] of [...held]) {
        held.delete(id);
        hold.release();
      }
    };
    fixture.invoke = async (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => {
      if (!COMMANDS.has(command)) return next(command, args, extensions);
      if (options.delay) await wait(options.delay);
      const failure = failNext[command];
      if (failure) {
        failTimes[command] = (failTimes[command] ?? 1) - 1;
        if (failTimes[command] <= 0) {
          delete failNext[command];
          delete failTimes[command];
        }
        throw copy(failure);
      }
      if (command === 'planner_cancel_parse') {
        const hold = held.get(String(args.requestId));
        if (hold) {
          held.delete(String(args.requestId));
          hold.cancel();
        }
        return null;
      }
      if (!extensions.some((extension) => extension.id === 'planner' && extension.enabled)) throw error('forbidden', '계획 확장 기능이 꺼져 있습니다.');
      const requestId = String(args.requestId ?? '');
      if (!/^[A-Za-z0-9_-]{1,64}$/.test(requestId)) throw invalid('request_id', '요청을 확인해 주세요.');
      const text = String(args.capture?.text ?? '');
      if (!text.trim()) throw invalid('/text', '메모에 내용을 적어 주세요.');
      if ([...text].length > 500) throw invalid('/text', '메모는 1자에서 500자까지 적어 주세요.');
      const assistant = (window as any).__assistantFixture;
      const status = assistant ? assistant.status() : { ready: false, blocked: 'extension_off' };
      if (!status.ready) throw error('llm_unavailable', manual(status.blocked, command));
      const answer = answers.shift() ?? { drafts: [], leftover: '' };
      const read: PlannerCaptureRead = { command, text, requestId, outcome: 'pending' };
      if (args.capture?.time_zone !== undefined) read.time_zone = args.capture.time_zone;
      reads.push(read);
      if (answer.hold) {
        const stopped = await new Promise<boolean>((resolve) => held.set(requestId, { release: () => resolve(false), cancel: () => resolve(true) }));
        if (stopped) {
          read.outcome = 'cancelled';
          throw error('llm_unavailable', '읽기를 취소했습니다.');
        }
      }
      if ('error' in answer) {
        read.outcome = 'failed';
        throw copy(answer.error);
      }
      read.outcome = 'answered';
      return { drafts: copy(answer.drafts), leftover: answer.leftover ?? '' };
    };
  }, { options });
}

/** The reads the mocked backend took, oldest first (a read refused before sending is not one). */
export async function plannerCaptureState(page: Page): Promise<PlannerCaptureRead[]> {
  return page.evaluate(() => (window as any).__plannerFixture.captureState());
}

/** Lets every held read answer. */
export async function releasePlannerCapture(page: Page) {
  await page.evaluate(() => (window as any).__plannerFixture.releaseCapture());
}

// ---- 공지 요건 읽기: planner_read_notice, and planner_cancel_parse for it ----

/**
 * What one notice read answers: the AI's reading, from which the intake and
 * the deadline are made as the backend makes them, or a rejection. `deadline`
 * is the `ordinal` of the notice date (mockDesktop's `noticeDates`) the AI
 * chose, `refused` for an id the notice does not have, or none. `hold` keeps
 * the read waiting until it is cancelled or released.
 */
export type PlannerNoticeAnswer = ({
  summary?: string;
  requirements?: string[];
  deliverables?: string[];
  notes?: string[];
  deadline?: number | 'refused';
  truncated?: boolean;
  excerpt_only?: boolean;
} | { error: PlannerError }) & { hold?: boolean };

/** A notice read the mocked backend took: its notice and request id, and how it ended. */
export interface PlannerNoticeRead { documentId: number; requestId: string; outcome: 'pending' | 'answered' | 'failed' | 'cancelled' }

export interface PlannerFixtureOptions {
  /** The answers of the notice reads sent, in turn; once they run out a read finds a summary alone. */
  noticeReads?: PlannerNoticeAnswer[];
}

// Mirrors src-tauri/src/planner (notice.rs, model/notice.rs, error.rs; B18)
// and the core's prefill (notice_intake): the request id (422), the planner
// off (403), the notice among mockDesktop's entries: unknown (404), in 휴지통
// (409), a Cybercampus course notice (403); then the AI 도우미 not ready or
// the switch off (503 `llm_unavailable` saying what to set). Such a read
// sends nothing and is not recorded. A read sent takes the next answer; the
// due of a picked date is its end (Seoul), and a date already over is
// `past`. planner_cancel_parse stops a held read (503 "읽기를 취소했습니다."),
// and turning the switch off stops every held one (mockAssistant). failPlannerNext
// reaches planner_read_notice too.
async function mockPlannerNotice(page: Page, options: PlannerFixtureOptions) {
  await page.addInitScript(({ options }: { options: PlannerFixtureOptions }) => {
    const pageWindow = window as any;
    const fixture = pageWindow.__plannerFixture;
    const next: (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => Promise<any> = fixture.invoke;
    const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value));
    const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
    const COMMAND = 'planner_read_notice';
    let failure: PlannerError | null = options.failNext?.[COMMAND] ?? null;
    let failTimes = 1;
    const answers: PlannerNoticeAnswer[] = copy(options.noticeReads ?? []);
    const reads: PlannerNoticeRead[] = [];
    // Held reads by request id: release lets one answer, cancel stops it (by the person, or settings that changed).
    const held = new Map<string, { release: () => void; cancel: (cause: 'user' | 'settings') => void }>();
    const BY_HAND = '계획 내용을 직접 채워 주세요';
    const SEOUL = 9 * 3_600_000;

    const error = (code: string, message: string, issues: { path: string; message: string }[] = []) => ({ code, message, issues });
    // PlannerError::notice_manual, by what assistant_status says keeps AI manual.
    const manual = (blocked: string | null) => {
      switch (blocked) {
        case 'extension_off': return `AI 도우미가 꺼져 있습니다. ${BY_HAND}.`;
        case 'no_address': case 'no_model': return `AI 도우미의 주소와 모델을 먼저 저장해 주세요. 지금은 ${BY_HAND}.`;
        case 'no_key_store': return `이 기기에는 API 키를 둘 보안 저장소가 없어 AI 도우미를 쓸 수 없습니다. ${BY_HAND}.`;
        case 'no_key': return `AI 도우미의 API 키를 먼저 저장해 주세요. 지금은 ${BY_HAND}.`;
        case 'no_consent': return `AI 도우미로 공지를 보내는 데 아직 동의하지 않았습니다. 설정 › AI 도우미에서 동의하거나 ${BY_HAND}.`;
        case 'budget_off': return `AI 예산이 0달러로 정해져 있어 AI 도우미를 쓰지 않습니다. ${BY_HAND}.`;
        default: return `AI 도우미 설정을 읽지 못했습니다. 잠시 뒤 다시 시도하거나 ${BY_HAND}.`;
      }
    };
    // A Seoul wall time as an RFC 3339 instant.
    const instant = (day: string, time: string) => new Date(Date.parse(`${day}T${time}:00.000Z`) - SEOUL).toISOString();
    const lines = (items: string[]) => items.map((item) => `- ${item}`).join('\n');

    const failOthers = fixture.failNext;
    fixture.failNext = (command: string, error: PlannerError, times: number) => {
      if (command !== COMMAND) return failOthers(command, error, times);
      failure = error;
      failTimes = times;
    };
    fixture.noticeReads = () => copy(reads);
    fixture.releaseNotice = () => {
      for (const [id, hold] of [...held]) {
        held.delete(id);
        hold.release();
      }
    };
    fixture.noticeSettingsChanged = () => {
      for (const [id, hold] of [...held]) {
        held.delete(id);
        hold.cancel('settings');
      }
    };
    fixture.invoke = async (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => {
      // The backend stops a 말로 적기 read first; a request id of a notice read stops that.
      if (command === 'planner_cancel_parse' && held.has(String(args.requestId))) {
        const hold = held.get(String(args.requestId))!;
        held.delete(String(args.requestId));
        hold.cancel('user');
        return null;
      }
      if (command !== COMMAND) return next(command, args, extensions);
      if (options.delay) await wait(options.delay);
      if (failure) {
        const thrown = failure;
        if (--failTimes <= 0) failure = null;
        throw copy(thrown);
      }
      const requestId = String(args.requestId ?? '');
      if (!/^[A-Za-z0-9_-]{1,64}$/.test(requestId)) throw error('validation_failed', '요청을 확인해 주세요.', [{ path: 'request_id', message: '요청을 확인해 주세요.' }]);
      if (!extensions.some((extension) => extension.id === 'planner' && extension.enabled)) throw error('forbidden', '계획 확장 기능이 꺼져 있습니다.');
      const desktop = pageWindow.__fixture;
      const entry = desktop.entries.find((item: { id: number }) => item.id === args.documentId);
      if (!entry) throw error('not_found', '공지를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.');
      if (entry.trashed) throw error('illegal_transition', '휴지통에 있는 공지는 읽을 수 없습니다. 공지를 되살린 뒤 다시 시도해 주세요.');
      if (entry.source_id === 'cybercampus') throw error('forbidden', `사이버캠퍼스 강의 공지는 AI 도우미로 보내지 않습니다. ${BY_HAND}.`);
      const assistant = pageWindow.__assistantFixture;
      const status = assistant ? assistant.status() : { ready: false, blocked: 'extension_off', notice_requirements: true };
      if (!status.ready) throw error('llm_unavailable', manual(status.blocked));
      if (!status.notice_requirements) throw error('llm_unavailable', `공지에서 요건 읽기가 꺼져 있습니다. 설정 › AI 도우미에서 켜거나 ${BY_HAND}.`);
      const answer = answers.shift() ?? { summary: '공지 요약' };
      const read: PlannerNoticeRead = { documentId: entry.id, requestId, outcome: 'pending' };
      reads.push(read);
      if (answer.hold) {
        const stopped = await new Promise<'user' | 'settings' | null>((resolve) => held.set(requestId, { release: () => resolve(null), cancel: (cause) => resolve(cause) }));
        if (stopped) {
          read.outcome = 'cancelled';
          throw error('llm_unavailable', stopped === 'settings' ? 'AI 도우미 설정이 바뀌어 읽기를 멈췄습니다. 다시 시도해 주세요.' : '읽기를 취소했습니다.');
        }
      }
      if ('error' in answer) {
        read.outcome = 'failed';
        throw copy(answer.error);
      }
      // The notice's dates as notice_dates lists them; the chosen one ends at its last day and time.
      const dates = (desktop.options.noticeDates ?? []).filter((date: { document_id: number }) => date.document_id === entry.id)
        .map(({ saved: _, ...date }: any) => ({ end_day: null, end_time: null, ...date }));
      let deadline: { state: string; date: unknown } = { state: answer.deadline === 'refused' ? 'refused' : 'none', date: null };
      let due_at: string | null = null;
      let due_date: string | null = null;
      if (typeof answer.deadline === 'number') {
        const date = dates.find((item: { ordinal: number }) => item.ordinal === answer.deadline);
        if (!date) deadline = { state: 'refused', date: null };
        else {
          const day: string = date.end_day ?? date.day;
          const time: string | null = date.end_day ? date.end_time : date.time;
          const at = time && time < '24:00' ? instant(day, time) : null;
          const today = new Date(Date.now() + SEOUL).toISOString().slice(0, 10);
          if (at ? Date.parse(at) <= Date.now() : day < today) deadline = { state: 'past', date };
          else {
            deadline = { state: 'picked', date };
            if (at) due_at = at;
            else due_date = day;
          }
        }
      }
      const summary = answer.summary ?? '';
      const requirements = answer.requirements ?? [];
      const deliverables = answer.deliverables ?? [];
      const description = [summary, lines(requirements)].filter(Boolean).join('\n\n') || null;
      const deliverable = deliverables.length === 0 ? null : deliverables.length === 1 ? deliverables[0] : lines(deliverables);
      read.outcome = 'answered';
      return copy({
        intake: {
          input: { title: entry.title, description, deliverable, due_at, due_date, estimated_scope: null, current_progress: null,
            availability_confirmed: null, prerequisites: null, priority: null, max_focus_minutes: null, review_needed: null },
          origin: { kind: 'notice', reference: [entry.source_id, entry.external_id] },
        },
        summary, requirements, deliverables, notes: answer.notes ?? [], deadline,
        truncated: answer.truncated ?? false, excerpt_only: answer.excerpt_only ?? false,
      });
    };
  }, { options });
}

/** The notice reads the mocked backend took, oldest first (a read refused before sending is not one). */
export async function plannerNoticeReads(page: Page): Promise<PlannerNoticeRead[]> {
  return page.evaluate(() => (window as any).__plannerFixture.noticeReads());
}

/** Lets every held notice read answer. */
export async function releasePlannerNotice(page: Page) {
  await page.evaluate(() => (window as any).__plannerFixture.releaseNotice());
}

// ---- Templates saved from goals (DECISIONS D30): planner_list_templates,
// planner_get_template, planner_save_template, planner_rename_template and
// planner_delete_template ----

type PlannerTemplate = import('../../src/lib/types').PlannerTemplate;

export interface PlannerFixtureOptions {
  /** Saved templates the backend starts with; listed by name, then id. */
  templates?: PlannerTemplate[];
}

/** A saved template of three steps; the id and times are fixed unless given. */
export function plannerTemplate(overrides: Partial<PlannerTemplate> = {}): PlannerTemplate {
  const step = (key: string, title: string, kind: 'prep' | 'work' | 'review', p50: number, depends_on: string[]) => ({
    key, title, deliverable: title, done_criteria: '결과물이 요구 사항에 맞는지 확인함', kind, estimate: { p50_minutes: p50, p90_minutes: p50 * 2 }, depends_on, splittable: kind === 'work',
  });
  return {
    id: '01937000-0000-7000-8000-00000000e001', name: '기말 보고서',
    steps: [step('s1', '자료 조사', 'prep', 30, []), step('s2', '초안 쓰기', 'work', 120, ['s1']), step('s3', '다듬고 검토', 'review', 30, ['s2'])],
    stats: { sample_count: null, mean_ratio: null, p90_ratio: null }, source: 'user', confidence: 0.6, version: 1,
    created_at: '2026-11-20T03:00:00.000Z', updated_at: '2026-11-20T03:00:00.000Z', ...overrides,
  };
}

// Mirrors src-tauri/src/planner (commands.rs, model/template.rs, error.rs) over
// the core's templates (crates/planner/app/src/templates.rs): saving reads the
// goal from the mocked goals and its live tasks from the base mock, one step
// each in the goal's order (the first `prep`, the last `review`, the rest
// `work`; the base estimate, else 60/120), and refuses a blank or long
// name, an unknown goal, a goal without tasks, fewer than 3 or more than 12
// tasks and a step over 240 minutes in the backend's words. Renaming and
// deleting take the template's version (412, 404). The catalog is by name,
// then id, its cursor an offset. Writes are refused while the planner is off;
// failNext and failPlannerNext reach these commands too.
async function mockPlannerTemplates(page: Page, options: PlannerFixtureOptions) {
  await page.addInitScript(({ options }: { options: PlannerFixtureOptions }) => {
    const fixture = (window as any).__plannerFixture;
    const next: (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => Promise<any> = fixture.invoke;
    const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value));
    const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
    const COMMANDS = new Set(['planner_list_templates', 'planner_get_template', 'planner_save_template', 'planner_rename_template', 'planner_delete_template']);
    const failNext: Record<string, PlannerError> = Object.fromEntries(Object.entries(options.failNext ?? {}).filter(([command]) => COMMANDS.has(command)));
    const failTimes: Record<string, number> = {};
    let templates: PlannerTemplate[] = copy(options.templates ?? []);
    let sequence = 0;
    let clock = Date.parse('2026-11-24T00:00:00.000Z');
    const now = () => new Date(clock += 1000).toISOString();
    const nextId = () => `01937000-0000-7000-8000-${(0xe100 + ++sequence).toString(16).padStart(12, '0')}`;

    type Issue = { path: string; message: string };
    const error = (code: string, message: string, issues: Issue[] = []) => ({ code, message, issues });
    const invalid = (path: string, message: string) => error('validation_failed', message, [{ path, message }]);
    const STALE = '그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.';
    const MISSING = '고른 틀을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.';
    const TOO_LONG = '예상 시간이 240분을 넘는 할 일이 있습니다. 할 일을 나누거나 예상 시간을 줄인 뒤 저장해 주세요.';
    const sorted = () => [...templates].sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : a.id.localeCompare(b.id)));
    const named = (text: unknown): string => {
      const name = String(text ?? '').trim();
      if (!name) throw invalid('/name', '틀 이름을 입력해 주세요.');
      if (name.length > 200) throw invalid('/name', '틀 이름은 200자까지 쓸 수 있습니다.');
      return name;
    };
    const find = (id: string) => {
      const template = templates.find((item) => item.id === id);
      if (!template) throw error('not_found', MISSING);
      return template;
    };

    async function goal(id: string, extensions: { id: string; enabled: boolean }[]) {
      let cursor: string | null = null;
      do {
        const page: { items: { id: string; title: string; task_ids: string[] }[]; next_cursor: string | null } = await next('planner_list_goals', { query: cursor ? { limit: 100, cursor } : { limit: 100 } }, extensions);
        const found = page.items.find((item) => item.id === id);
        if (found) return found;
        cursor = page.next_cursor;
      } while (cursor);
      return null;
    }

    async function save(args: any, extensions: { id: string; enabled: boolean }[]): Promise<PlannerTemplate> {
      const request = args.template ?? {};
      if (!/^[0-9a-f-]{36}$/.test(String(request.goal_id ?? ''))) throw invalid('/goal_id', '고른 목표를 찾을 수 없습니다. 다시 골라 주세요.');
      const name = request.name === undefined || request.name === null ? null : named(request.name);
      const found = await goal(request.goal_id, extensions);
      if (!found) throw error('not_found', '목표를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.');
      const { tasks } = fixture.state();
      const live = found.task_ids.map((id) => tasks.find((task: { id: string }) => task.id === id)).filter(Boolean);
      if (!live.length) throw invalid('/goal_id', '이 목표에는 틀로 저장할 할 일이 없습니다.');
      if (live.length < 3 || live.length > 12) throw invalid('/steps', '틀에는 할 일이 3개에서 12개 있어야 합니다. 이 목표의 할 일 수를 확인해 주세요.');
      const keys = new Map(live.map((task: { id: string }, index: number) => [task.id, `s${index + 1}`]));
      const steps = live.map((task: any, index: number) => {
        const base = task.estimate?.base;
        return {
          key: `s${index + 1}`, title: task.title, deliverable: task.title, done_criteria: '결과물이 요구 사항에 맞는지 확인함',
          kind: index === 0 ? 'prep' : index === live.length - 1 ? 'review' : 'work',
          estimate: { p50_minutes: base?.p50_minutes ?? 60, p90_minutes: base?.p90_minutes ?? 120 },
          depends_on: (task.depends_on ?? []).map((id: string) => keys.get(id)).filter(Boolean), splittable: Boolean(task.splittable),
        };
      });
      const large = steps.find((step: { estimate: { p50_minutes: number } }) => step.estimate.p50_minutes > 240);
      if (large) throw invalid(large.key, TOO_LONG);
      const at = now();
      const template: PlannerTemplate = {
        id: nextId(), name: name ?? found.title.trim().slice(0, 200), steps, stats: { sample_count: null, mean_ratio: null, p90_ratio: null },
        source: 'user', confidence: 0.6, version: 1, created_at: at, updated_at: at,
      };
      templates.push(template);
      return copy(template);
    }

    fixture.templateState = () => copy(sorted());
    // Another device (or learning) changed a template: its version moves on; `deleted` removes it.
    fixture.changeTemplate = (id: string, changes: Partial<PlannerTemplate> & { deleted?: boolean }) => {
      const template = templates.find((item) => item.id === id);
      if (!template) return;
      if (changes.deleted) templates = templates.filter((item) => item !== template);
      else Object.assign(template, copy(changes), { version: template.version + 1 });
    };
    const failOthers = fixture.failNext;
    fixture.failNext = (command: string, failure: PlannerError, times: number) => {
      if (!COMMANDS.has(command)) return failOthers(command, failure, times);
      failNext[command] = failure;
      failTimes[command] = times;
    };
    fixture.invoke = async (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => {
      if (!COMMANDS.has(command)) return next(command, args, extensions);
      if (options.delay) await wait(options.delay);
      const failure = failNext[command];
      if (failure) {
        failTimes[command] = (failTimes[command] ?? 1) - 1;
        if (failTimes[command] <= 0) {
          delete failNext[command];
          delete failTimes[command];
        }
        throw copy(failure);
      }
      const reads = command === 'planner_list_templates' || command === 'planner_get_template';
      if (!reads && !extensions.some((extension) => extension.id === 'planner' && extension.enabled)) {
        throw error('forbidden', '계획 확장 기능이 꺼져 있습니다.');
      }
      switch (command) {
        case 'planner_list_templates': {
          const query = args?.query ?? {};
          const needle = String(query.query ?? '').trim().toLowerCase();
          const offset = query.cursor ? Number(query.cursor) : 0;
          const limit = Math.min(100, Math.max(1, query.limit ?? 20));
          const matching = sorted().filter((template) => !needle || template.name.toLowerCase().includes(needle));
          const items = matching.slice(offset, offset + limit);
          return { items: copy(items), next_cursor: offset + limit < matching.length ? String(offset + limit) : null };
        }
        case 'planner_get_template': return copy(find(args.id));
        case 'planner_save_template': return save(args, extensions);
        case 'planner_rename_template': {
          const name = named(args.name);
          const template = find(args.id);
          if (template.version !== args.expectedVersion) throw error('version_conflict', STALE);
          if (template.name !== name) Object.assign(template, { name, version: template.version + 1, updated_at: now() });
          return copy(template);
        }
        default: {
          const template = find(args.id);
          if (template.version !== args.expectedVersion) throw error('version_conflict', STALE);
          templates = templates.filter((item) => item !== template);
          return null;
        }
      }
    };
  }, { options });
}

/** The templates the mocked backend holds, by name. */
export async function plannerTemplateState(page: Page): Promise<PlannerTemplate[]> {
  return page.evaluate(() => (window as any).__plannerFixture.templateState());
}

/** Another device, or learning, changed a template (its version moves on); `deleted` removes it. */
export async function changePlannerTemplate(page: Page, id: string, changes: Partial<PlannerTemplate> & { deleted?: boolean }) {
  await page.evaluate(({ id, changes }) => (window as any).__plannerFixture.changeTemplate(id, changes), { id, changes });
}

// ---- 다시 맞추기: planner_{request,list,get,approve,reject}_replan_proposal(s),
// planner_replan_alert_activation and the planner://replan-alert-clicked event ----

type PlannerReplanProposal = import('../../src/lib/types').PlannerReplanProposal;

export interface PlannerFixtureOptions {
  /** 다시 맞추기 proposals the backend starts with (`plannerReplanProposal`), in any state. */
  replanProposals?: PlannerReplanProposal[];
  /**
   * What a request computes for a plan, by plan id: the blocks the scheduler would place from now on.
   * Without one a request proposes the plan's future unlocked blocks as they are, so nothing changes.
   */
  replanCandidates?: Record<string, { task_id: string; start_at: string; end_at: string }[]>;
  /** A 다시 맞추기 alert clicked before the window listened, by proposal id: the activation command hands it over once. */
  pendingReplanAlert?: string;
}

/** A pending detected proposal as the backend returns it; ids and times are fixed unless given. */
export function plannerReplanProposal(overrides: Partial<PlannerReplanProposal> = {}): PlannerReplanProposal {
  const metrics = {
    total_focus_min: 0, min_slack_min: 0, max_daily_load_min: 0, avg_daily_load_min: 0, context_switches: 0,
    changed_blocks: 0, deficit_min: 0, capacity_deficit_min: 0, p90_coverage_ratio: 1,
  };
  return {
    id: '01937000-0000-7000-8000-00000000c001', plan_id: '01937000-0000-7000-8000-0000000000d1', state: 'pending',
    trigger: { kind: 'commitment_conflict', reason: 'commitment_overlap', detected_at: '2026-11-24T00:30:00.000Z', affected_task_ids: [] },
    base_plan_version_id: '01937000-0000-7000-8000-0000000000d2', base_plan_version: 4, availability_version: 1,
    candidate: { blocks: [], metrics, changed_blocks: 0, bound: 2, flags: [], explanation_items: [] },
    before: null, expires_at: '2026-11-25T00:30:00.000Z', version: 1, created_at: '2026-11-24T00:30:00.000Z', ...overrides,
  };
}

// Mirrors src-tauri/src/planner (model/replan.rs, error.rs, proactive/mod.rs)
// and the core's replan over the plan mock's rows, in the owner's zone
// (Asia/Seoul, UTC+9). A request computes the candidate the test gave for the
// plan (`replanCandidates`), else the plan's future unlocked blocks as they
// are, with the before snapshot of the plan's blocks from now on; it supersedes
// that plan's pending proposal of the same reason (DECISIONS D34). Holds go by
// plan and reason for a day after a rejection, and the day's cap is two
// proposals of any plan made that Seoul day, but a request for a plan with a
// block over an appointment is not held back by it (DECISIONS D47, where
// planner_list_block_conflicts also lives). Listing and reading expire a
// pending proposal past its day, of a plan gone or of a plan whose version in
// force changed; approving does not, and checks the hours, the state, the
// expiry, the plan's version, the tasks and the starts in the core's order,
// then supersedes the plan's unlocked future blocks (a block finished by focus
// stays, DECISIONS D35) and writes the candidate as the plan's next version,
// made by `replan`. The activation command and the event are those of the
// block reminders (`mockPlannerReminders`). "Now" is the page's clock.
async function mockPlannerReplan(page: Page, options: PlannerFixtureOptions) {
  await page.addInitScript(({ options }: { options: PlannerFixtureOptions }) => {
    const EVENT = 'planner://replan-alert-clicked';
    const fixture = (window as any).__plannerFixture;
    const internals = (window as any).__TAURI_INTERNALS__;
    const next: (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => Promise<any> = fixture.invoke;
    const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value));
    const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
    const failNext: Record<string, any> = {};
    const failTimes: Record<string, number> = {};
    const proposals: any[] = copy(options.replanProposals ?? []);
    const holds: { plan_id: string; reason: string; until: number }[] = [];
    const rejectReasons: Record<string, string | null> = {};
    let sequence = 0;
    const nextId = () => `01937000-0000-7000-8000-${(0xc100 + ++sequence).toString(16).padStart(12, '0')}`;

    type Issue = { path: string; message: string };
    const error = (code: string, message: string, issues: Issue[] = []) => ({ code, message, issues });
    const invalid = (issues: Issue[]) => error('validation_failed', issues.length === 1 ? issues[0].message : '입력값을 확인해 주세요.', issues);
    const STALE = '그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.';
    const HOURS_CHANGED = '그사이 가용 시간이 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.';
    const PICK = '고른 항목을 찾을 수 없습니다. 다시 골라 주세요.';
    const MISSING = '다시 맞추기 제안을 찾을 수 없습니다. 제안을 다시 불러와 주세요.';
    const PLAN_MISSING = '계획을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.';
    const NO_SCHEDULE = '승인한 일정이 없는 계획은 다시 맞출 수 없습니다. 먼저 일정을 승인해 주세요.';
    const HELD = '이 계획에서 같은 이유의 제안을 거절한 지 하루가 지나지 않았습니다. 나중에 다시 요청해 주세요.';
    const DAILY = '오늘은 다시 맞추기 제안을 더 받을 수 없습니다. 내일 다시 요청해 주세요.';
    const STATES: Record<string, string> = {
      approved: '이미 승인한 제안입니다. 제안을 다시 불러와 주세요.',
      rejected: '이미 거절한 제안입니다. 제안을 다시 불러와 주세요.',
      superseded: '새 제안으로 바뀐 제안입니다. 제안을 다시 불러와 주세요.',
      expired: '기한이 지났거나 그사이 계획이 바뀐 제안입니다. 다시 맞추기를 다시 요청해 주세요.',
    };
    const PAST_DAY = '만든 지 하루가 지난 제안입니다. 다시 맞추기를 다시 요청해 주세요.';
    const PLAN_CHANGED = '그사이 계획이 바뀌었습니다. 다시 맞추기를 다시 요청해 주세요.';
    const VANISHED = '제안에 든 할 일이 그사이 끝났거나 삭제되었습니다. 다시 맞추기를 다시 요청해 주세요.';
    const STARTED = '제안한 블록 가운데 이미 시작 시각이 지난 것이 있습니다. 다시 맞추기를 다시 요청해 주세요.';
    const PLAN_ID = '다시 맞출 계획을 찾을 수 없습니다. 다시 골라 주세요.';
    const REASON = '다시 맞추는 이유를 확인해 주세요.';
    const AFFECTED = '이 계획에서 아직 끝나지 않은 할 일만 고를 수 있습니다. 다시 골라 주세요.';
    const AFFECTED_COUNT = '다시 맞출 할 일은 1개에서 500개까지 고를 수 있습니다.';
    const TOO_LONG = '거절 이유는 500자까지 쓸 수 있습니다.';
    const STATE_QUERY = '제안 상태를 확인해 주세요.';
    const LIST = '목록을 이어서 불러오지 못했습니다. 처음부터 다시 불러와 주세요.';
    const REASONS = ['deadline_slack_negative', 'commitment_overlap', 'early_completion_capacity', 'dependency_change', 'user_request'];
    const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
    const MINUTE = 60_000;
    const DAY = 1_440 * MINUTE;
    const SEOUL = 540 * MINUTE;
    const iso = (ms: number) => new Date(ms).toISOString();
    const localDate = (ms: number) => new Date(ms + SEOUL).toISOString().slice(0, 10);
    const minutes = (block: { start_at: string; end_at: string }) => Math.round((Date.parse(block.end_at) - Date.parse(block.start_at)) / MINUTE);
    const byStart = (a: any, b: any) => Date.parse(a.start_at) - Date.parse(b.start_at) || Date.parse(a.end_at) - Date.parse(b.end_at) || String(a.id ?? '').localeCompare(String(b.id ?? ''));
    const rows = () => fixture.planRows();
    const livePlan = (id: string) => rows().plans.find((plan: any) => plan.id === id && !plan.deleted);
    const liveTask = (id: string) => fixture.state().tasks.find((task: any) => task.id === id);
    const titleOf = (id: string) => liveTask(id)?.title ?? null;
    // The plan's blocks as the screens read them: a block finished by focus reads done.
    const planBlocks = (planId: string) => fixture.planState().blocks.filter((block: any) => block.plan_id === planId && block.status !== 'superseded');

    // planner_list_block_conflicts (DECISIONS D47): the plans in force, by id, whose blocks that have not
    // started and are not done lie over an occurrence of the appointments `ids` (every one without), named
    // by their goal's title or their first live task's, with the open tasks of those blocks.
    const conflicts = (ids: string[] | null, now: number) => rows().plans
      .filter((plan: any) => !plan.deleted && plan.status === 'active' && plan.current_version_id)
      .sort((a: any, b: any) => a.id.localeCompare(b.id))
      .flatMap((plan: any) => {
        const ahead = planBlocks(plan.id).filter((block: any) => block.status !== 'done' && Date.parse(block.start_at) >= now);
        if (!ahead.length) return [];
        const to = Math.max(...ahead.map((block: any) => Date.parse(block.end_at)));
        const spans = (fixture.commitmentOccurrences?.(ids, now, to) ?? []).map((occurrence: any) => [Date.parse(occurrence.start_at), Date.parse(occurrence.end_at)]);
        const over = ahead.filter((block: any) => spans.some(([from, until]: number[]) => Date.parse(block.start_at) < until && Date.parse(block.end_at) > from));
        if (!over.length) return [];
        const goal = 'goal_id' in plan.scope ? (fixture.intakeState?.().goals ?? []).find((item: any) => item.id === plan.scope.goal_id) : null;
        const first = 'task_ids' in plan.scope ? plan.scope.task_ids.map(titleOf).find((title: string | null) => title !== null) ?? null : null;
        return [{
          plan_id: plan.id, plan_version: plan.version, scope: copy(plan.scope), goal_title: goal?.title ?? null, task_title: first,
          block_count: over.length, first_start_at: iso(Math.min(...over.map((block: any) => Date.parse(block.start_at)))),
          task_ids: [...new Set<string>(over.map((block: any) => block.task_id))].filter((id) => { const task = liveTask(id); return task && task.status !== 'done'; }).sort(),
        }];
      });
    fixture.blockConflicts = (ids: string[] | null) => conflicts(ids, Date.now());

    // Pending proposals past their day, of a plan gone or of a plan whose version in force changed.
    const expire = (now: number) => {
      for (const proposal of proposals) {
        if (proposal.state !== 'pending') continue;
        const plan = livePlan(proposal.plan_id);
        if (Date.parse(proposal.expires_at) <= now || !plan || plan.current_version_id !== proposal.base_plan_version_id) {
          proposal.state = 'expired';
          proposal.version += 1;
        }
      }
    };
    // Each task's slack before its due: from its last block's end, in minutes; the tightest one.
    const slackOf = (blocks: any[], now: number) => {
      const task_slack = [...new Set<string>(blocks.map((block) => block.task_id))].flatMap((id) => {
        const due = liveTask(id)?.due_at;
        if (!due) return [];
        const last = Math.max(now, ...blocks.filter((block) => block.task_id === id).map((block) => Date.parse(block.end_at)));
        return [{ task_id: id, title: titleOf(id), due_at: due, slack_min: (Date.parse(due) - last) / MINUTE }];
      });
      return { task_slack, min_slack_min: task_slack.length ? Math.min(...task_slack.map((item) => item.slack_min)) : 0 };
    };
    const build = (plan: any, reason: string, affected: string[], now: number) => {
      const kept = planBlocks(plan.id).filter((block: any) => block.status !== 'done' && Date.parse(block.start_at) >= now).sort(byStart);
      const movable = kept.filter((block: any) => !block.locked && block.status === 'planned');
      const blocks = (options.replanCandidates?.[plan.id] ?? movable)
        .map((block: any) => ({ task_id: block.task_id, title: titleOf(block.task_id), start_at: iso(Date.parse(block.start_at)), end_at: iso(Date.parse(block.end_at)) }))
        .sort(byStart);
      const key = (block: any) => `${block.task_id}|${Date.parse(block.start_at)}|${Date.parse(block.end_at)}`;
      const left = movable.map(key);
      let changed = 0;
      for (const block of blocks) {
        const index = left.indexOf(key(block));
        if (index === -1) changed += 1;
        else left.splice(index, 1);
      }
      changed += left.length;
      const bound = 2 * movable.length + 2;
      const before = slackOf(kept, now);
      const after = slackOf(blocks, now);
      const total = blocks.reduce((sum: number, block: any) => sum + minutes(block), 0);
      return {
        id: nextId(), plan_id: plan.id, state: 'pending',
        trigger: { kind: 'user_request', reason, detected_at: iso(now), affected_task_ids: affected },
        base_plan_version_id: plan.current_version_id, base_plan_version: plan.version, availability_version: fixture.state().availability.version,
        candidate: {
          blocks,
          metrics: {
            total_focus_min: total, min_slack_min: after.min_slack_min, max_daily_load_min: 0, avg_daily_load_min: 0, context_switches: 0,
            changed_blocks: changed, deficit_min: 0, capacity_deficit_min: 0, p90_coverage_ratio: 1,
          },
          changed_blocks: changed, bound, flags: changed > bound ? ['bound_exceeded'] : [], explanation_items: [],
        },
        before: {
          captured_at: iso(now),
          blocks: kept.map((block: any) => ({
            id: block.id, plan_version_id: block.plan_version_id, task_id: block.task_id, title: titleOf(block.task_id),
            start_at: block.start_at, end_at: block.end_at, locked: block.locked, status: block.status, version: block.version,
          })),
          metrics: { total_focus_min: kept.reduce((sum: number, block: any) => sum + minutes(block), 0), min_slack_min: before.min_slack_min, task_slack: before.task_slack },
        },
        expires_at: iso(now + DAY), version: 1, created_at: iso(now),
      };
    };

    // The event's listener, found as mockPlannerReminders finds its own.
    const callbacks = new Map<number, (event: { event: string; id: number; payload: unknown }) => void>();
    let handler: number | null = null;
    let pending: string | null = options.pendingReplanAlert ?? null;
    let eventId = 0;
    if (internals) {
      const transform = internals.transformCallback;
      internals.transformCallback = (callback: any, once?: boolean) => {
        const id = transform(callback, once);
        callbacks.set(id, callback);
        return id;
      };
      const invoke = internals.invoke;
      internals.invoke = (command: string, args: any = {}, invokeOptions?: unknown) => {
        if (command === 'plugin:event|listen' && args.event === EVENT) handler = args.handler;
        if (command === 'plugin:event|unlisten' && args.event === EVENT) handler = null;
        return invoke(command, args, invokeOptions);
      };
    }
    // A click on a proposal's alert; `keepPending` also leaves it for the activation command.
    fixture.emitReplanAlert = (proposalId: string, keepPending = false) => {
      if (keepPending) pending = proposalId;
      if (handler !== null) callbacks.get(handler)?.({ event: EVENT, id: ++eventId, payload: proposalId });
    };
    fixture.replanAlertListening = () => handler !== null;
    fixture.replanState = () => copy({ proposals, holds: holds.map((hold) => ({ ...hold, until: iso(hold.until) })), rejectReasons });

    const commands = new Set(['planner_request_replan_proposal', 'planner_list_replan_proposals', 'planner_get_replan_proposal',
      'planner_approve_replan_proposal', 'planner_reject_replan_proposal', 'planner_replan_alert_activation', 'planner_list_block_conflicts']);
    const writes = new Set(['planner_request_replan_proposal', 'planner_approve_replan_proposal', 'planner_reject_replan_proposal']);
    const baseFailNext = fixture.failNext;
    fixture.failNext = (command: string, failure: any, times: number) => {
      if (!commands.has(command)) return baseFailNext(command, failure, times);
      failNext[command] = failure;
      failTimes[command] = times;
    };
    for (const [command, failure] of Object.entries(options.failNext ?? {})) if (commands.has(command)) fixture.failNext(command, failure, 1);
    fixture.invoke = async (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => {
      if (!commands.has(command)) return next(command, args, extensions);
      const plannerOn = extensions.some((extension) => extension.id === 'planner' && extension.enabled);
      if (command === 'planner_replan_alert_activation') {
        const proposal = pending;
        pending = null;
        return proposal && plannerOn ? proposal : null;
      }
      if (options.delay) await wait(options.delay);
      const failure = failNext[command];
      if (failure) {
        failTimes[command] -= 1;
        if (failTimes[command] <= 0) { delete failNext[command]; delete failTimes[command]; }
        throw copy(failure);
      }
      if (writes.has(command) && !plannerOn) throw error('forbidden', '계획 확장 기능이 꺼져 있습니다.');
      const now = Date.now();
      switch (command) {
        case 'planner_request_replan_proposal': {
          const request = args.request ?? {};
          const shape: Issue[] = [];
          if (typeof request.plan_id !== 'string' || !UUID.test(request.plan_id)) shape.push({ path: '/plan_id', message: PLAN_ID });
          if (request.reason !== undefined && !REASONS.includes(request.reason)) shape.push({ path: '/reason', message: REASON });
          (request.affected_task_ids ?? []).forEach((id: string, index: number) => {
            if (!UUID.test(id)) shape.push({ path: `/affected_task_ids/${index}`, message: AFFECTED });
          });
          if (shape.length) throw invalid(shape);
          const plan = livePlan(request.plan_id);
          if (!plan) throw error('not_found', PLAN_MISSING);
          if (plan.status !== 'active' || !plan.current_version_id) throw error('proposal_state_conflict', NO_SCHEDULE);
          // The plan's open tasks: those of its blocks still to do.
          const open = [...new Set<string>(planBlocks(plan.id).map((block: any) => block.task_id))]
            .filter((id) => { const task = liveTask(id); return task && task.status !== 'done'; }).sort();
          let affected = open;
          if (request.affected_task_ids !== undefined) {
            const ids: string[] = request.affected_task_ids;
            if (ids.length < 1 || ids.length > 500) throw invalid([{ path: '/affected_task_ids', message: AFFECTED_COUNT }]);
            const outside = ids.findIndex((id) => !open.includes(id));
            if (outside !== -1) throw invalid([{ path: `/affected_task_ids/${outside}`, message: AFFECTED }]);
            affected = [...new Set(ids)].sort();
          }
          const reason = request.reason ?? 'user_request';
          const hold = holds.find((item) => item.plan_id === plan.id && item.reason === reason && item.until > now);
          if (hold) throw { ...error('replan_suppressed', HELD), retry_after_sec: Math.max(1, Math.ceil((hold.until - now) / 1000)) };
          const today = localDate(now);
          // A request for a plan with a block over an appointment is not held back by the cap (DECISIONS D47).
          const over = conflicts(null, now).some((conflict: any) => conflict.plan_id === plan.id);
          if (!over && proposals.filter((item) => localDate(Date.parse(item.created_at)) === today).length >= 2) {
            const midnight = Date.parse(`${today}T00:00:00Z`) - SEOUL + DAY;
            throw { ...error('replan_suppressed', DAILY), retry_after_sec: Math.max(1, Math.ceil((midnight - now) / 1000)) };
          }
          const proposal = build(plan, reason, affected, now);
          for (const other of proposals) {
            if (other.state === 'pending' && other.plan_id === plan.id && other.trigger.reason === reason) {
              other.state = 'superseded';
              other.version += 1;
            }
          }
          proposals.push(proposal);
          return copy(proposal);
        }
        case 'planner_list_block_conflicts': {
          const ids = args.commitmentIds ?? null;
          if (ids !== null && ids.length > 500) throw invalid([{ path: '/commitment_ids', message: '약속은 한 번에 500개까지 확인할 수 있습니다.' }]);
          const wrong = (ids ?? []).findIndex((id: unknown) => typeof id !== 'string' || !UUID.test(id));
          if (wrong !== -1) throw invalid([{ path: `/commitment_ids/${wrong}`, message: '확인할 약속을 다시 골라 주세요.' }]);
          return copy(conflicts(ids, now));
        }
        case 'planner_list_replan_proposals': {
          const query = args.query ?? {};
          if (query.state !== undefined && !['pending', 'approved', 'rejected', 'expired', 'superseded'].includes(query.state)) {
            throw invalid([{ path: '/state', message: STATE_QUERY }]);
          }
          const limit = query.limit ?? 20;
          if (!Number.isInteger(limit) || limit < 1 || limit > 100) throw invalid([{ path: '/limit', message: LIST }]);
          if (query.cursor !== undefined && !UUID.test(query.cursor)) throw invalid([{ path: '/cursor', message: LIST }]);
          expire(now);
          const matching = proposals.filter((item) => (!query.state || item.state === query.state) && (!query.cursor || item.id < query.cursor))
            .sort((a, b) => b.id.localeCompare(a.id));
          const items = matching.slice(0, limit);
          return { items: copy(items), next_cursor: matching.length > limit ? items[items.length - 1].id : null };
        }
        case 'planner_get_replan_proposal': {
          if (!UUID.test(args.id)) throw invalid([{ path: 'id', message: PICK }]);
          expire(now);
          const proposal = proposals.find((item) => item.id === args.id);
          if (!proposal) throw error('not_found', MISSING);
          return copy(proposal);
        }
        case 'planner_reject_replan_proposal': {
          if (!UUID.test(args.id)) throw invalid([{ path: 'id', message: PICK }]);
          if (typeof args.reason === 'string' && [...args.reason].length > 500) throw invalid([{ path: '/reason', message: TOO_LONG }]);
          expire(now);
          const proposal = proposals.find((item) => item.id === args.id);
          if (!proposal) throw error('not_found', MISSING);
          if (proposal.version !== args.expectedVersion) throw error('version_conflict', STALE);
          if (proposal.state !== 'pending') throw error('proposal_state_conflict', STATES[proposal.state]);
          Object.assign(proposal, { state: 'rejected', version: proposal.version + 1 });
          rejectReasons[proposal.id] = args.reason ?? null;
          const until = now + DAY;
          const hold = holds.find((item) => item.plan_id === proposal.plan_id && item.reason === proposal.trigger.reason);
          if (hold) hold.until = Math.max(hold.until, until);
          else holds.push({ plan_id: proposal.plan_id, reason: proposal.trigger.reason, until });
          return copy(proposal);
        }
        case 'planner_approve_replan_proposal': {
          if (!UUID.test(args.id)) throw invalid([{ path: 'id', message: PICK }]);
          const proposal = proposals.find((item) => item.id === args.id);
          if (!proposal) throw error('not_found', MISSING);
          const { availability } = fixture.state();
          if (availability.version !== args.availabilityVersion) throw error('availability_changed', HOURS_CHANGED);
          if (proposal.state !== 'pending') throw error('proposal_state_conflict', STATES[proposal.state]);
          if (Date.parse(proposal.expires_at) <= now) throw error('proposal_state_conflict', PAST_DAY);
          if (proposal.availability_version !== availability.version) throw error('availability_changed', HOURS_CHANGED);
          const plan = livePlan(proposal.plan_id);
          if (!plan || plan.current_version_id !== proposal.base_plan_version_id) throw error('proposal_state_conflict', PLAN_CHANGED);
          if (proposal.candidate.blocks.some((block: any) => { const task = liveTask(block.task_id); return !task || task.status === 'done'; })) {
            throw error('proposal_state_conflict', VANISHED);
          }
          if (proposal.candidate.blocks.some((block: any) => Date.parse(block.start_at) < now)) throw error('proposal_state_conflict', STARTED);
          const finished = new Set(fixture.planState().blocks.filter((block: any) => block.status === 'done').map((block: any) => block.id));
          const { blocks, versions, nextId: rowId } = rows();
          for (const block of blocks) {
            if (block.plan_id === plan.id && block.status !== 'superseded' && !block.locked && !finished.has(block.id) && Date.parse(block.start_at) >= now) {
              Object.assign(block, { status: 'superseded', version: block.version + 1 });
            }
          }
          // A plan the test seeded holds a version the mock never wrote.
          const earlier = versions.filter((item: any) => item.plan_id === plan.id).map((item: any) => item.seq);
          const seeded = !versions.some((item: any) => item.id === plan.current_version_id);
          const version = {
            id: rowId(), plan_id: plan.id, seq: Math.max(seeded ? 1 : 0, ...earlier) + 1, candidate_id: null, created_by: 'replan',
            availability_version: availability.version, version: 1, created_at: iso(now), blocks: [] as any[],
          };
          for (const block of proposal.candidate.blocks) {
            const written = { id: rowId(), plan_version_id: version.id, task_id: block.task_id, start_at: block.start_at, end_at: block.end_at, locked: false, status: 'planned', version: 1, plan_id: plan.id };
            blocks.push(written);
            const { plan_id: _, ...shown } = written;
            version.blocks.push(shown);
          }
          version.blocks.sort(byStart);
          versions.push(version);
          Object.assign(plan, { current_version_id: version.id, version: plan.version + 1, updated_at: iso(now) });
          Object.assign(proposal, { state: 'approved', version: proposal.version + 1 });
          return copy(version);
        }
        default: throw `테스트에서 예상하지 않은 명령: ${command}`;
      }
    };
  }, { options });
}

/** What the mocked backend holds of 다시 맞추기: every proposal, the holds rejections made (until when) and each rejection's reason. */
export async function plannerReplanState(page: Page): Promise<{
  proposals: PlannerReplanProposal[]; holds: { plan_id: string; reason: string; until: string }[]; rejectReasons: Record<string, string | null>;
}> {
  return page.evaluate(() => (window as any).__plannerFixture.replanState());
}

/** Clicks a 다시 맞추기 alert: the window hears the event (and, with `keepPending`, the activation command still holds it). */
export async function emitReplanAlert(page: Page, proposalId: string, keepPending = false) {
  await page.evaluate(({ proposalId, keepPending }) => (window as any).__plannerFixture.emitReplanAlert(proposalId, keepPending), { proposalId, keepPending });
}

/** Whether the window listens for 다시 맞추기 alert clicks. */
export async function replanAlertListening(page: Page): Promise<boolean> {
  return page.evaluate(() => (window as any).__plannerFixture.replanAlertListening());
}


// ---- 열람실 × 집중 (PHASE4-PLAN §2.3, DECISIONS D41, B20): studium_save_focus
// and the events planner://session-changed and studium://open-focus ----

// Mirrors src-tauri/src/studium/commands.rs and planner/commands.rs at the IPC
// boundary. studium_save_focus saves the choice on fixture.ts's seat snapshot
// (its `focus`; a snapshot without one reads as off), emits
// studium://state-changed and returns the snapshot; it starts no check (it
// does not refuse while studium is off: the 열람실 page that calls it shows only
// then). A session command this page sends (start, pause, resume, complete)
// emits planner://session-changed with the session it returned, before the
// answer arrives (the harder order: Rust emits before the command returns).
// A write made with the plan mock's invoke directly is another device's and
// emits nothing; `changeSessionElsewhere` is another window's (the mini
// window's pause), so it emits. `emitOpenFocus` is the mini window's 집중 화면
// 열기 reaching the main window.
async function mockStudiumFocus(page: Page) {
  await page.addInitScript(() => {
    const SESSION = 'planner://session-changed';
    const OPEN_FOCUS = 'studium://open-focus';
    const SESSION_COMMANDS = new Set(['planner_start_session', 'planner_pause_session', 'planner_resume_session', 'planner_complete_session']);
    const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value));
    const fixture = (window as any).__plannerFixture;
    const internals = (window as any).__TAURI_INTERNALS__;
    const callbacks = new Map<number, (event: { event: string; id: number; payload: unknown }) => void>();
    const listeners: Record<string, Map<number, number>> = { [SESSION]: new Map(), [OPEN_FOCUS]: new Map() };
    let eventId = 0;
    const emit = (event: string, payload: unknown) => {
      for (const handler of listeners[event].values()) callbacks.get(handler)?.({ event, id: ++eventId, payload: copy(payload) });
    };
    if (internals) {
      const transform = internals.transformCallback;
      internals.transformCallback = (callback: any, once?: boolean) => {
        const id = transform(callback, once);
        callbacks.set(id, callback);
        return id;
      };
      const invoke = internals.invoke;
      internals.invoke = async (command: string, args: any = {}, invokeOptions?: unknown) => {
        if (command === 'plugin:event|listen' && args.event in listeners) {
          const id = await invoke(command, args, invokeOptions);
          listeners[args.event].set(id, args.handler);
          return id;
        }
        if (command === 'plugin:event|unlisten' && args.event in listeners) listeners[args.event].delete(args.eventId);
        if (command === 'studium_save_focus') {
          const desktop = (window as any).__fixture;
          desktop.calls.push({ command, args: copy(args) });
          if (typeof args.enabled !== 'boolean') throw '집중과 함께 쓰기 값을 확인해 주세요.';
          if (desktop.studiumSaveError) throw '열람실 설정을 저장하지 못했습니다.';
          desktop.studium.focus = args.enabled;
          desktop.emitStudiumState();
          return copy(desktop.studium);
        }
        if (SESSION_COMMANDS.has(command)) {
          const session = await invoke(command, args, invokeOptions);
          emit(SESSION, session);
          return session;
        }
        return invoke(command, args, invokeOptions);
      };
    }
    fixture.changeSessionElsewhere = async (command: string, args: Record<string, unknown>) => {
      const session = await fixture.invoke(command, args, [{ id: 'planner', enabled: true }]);
      emit(SESSION, session);
      return session;
    };
    fixture.emitOpenFocus = () => emit(OPEN_FOCUS, null);
    fixture.focusListeners = () => ({ session: listeners[SESSION].size, openFocus: listeners[OPEN_FOCUS].size });
  });
}

/** Another window's session command (the mini window's pause or resume): the backend writes it and every window hears planner://session-changed. */
export async function changeSessionElsewhere(page: Page, command: string, args: Record<string, unknown>): Promise<PlannerWorkSession> {
  return page.evaluate(({ command, args }) => (window as any).__plannerFixture.changeSessionElsewhere(command, args), { command, args });
}

/** The mini window's 집중 화면 열기 reaching this (main) window. */
export async function emitOpenFocus(page: Page) {
  await page.evaluate(() => (window as any).__plannerFixture.emitOpenFocus());
}

/** How many listeners this page holds for planner://session-changed and studium://open-focus. */
export async function focusEventListeners(page: Page): Promise<{ session: number; openFocus: number }> {
  return page.evaluate(() => (window as any).__plannerFixture.focusListeners());

}

// ---- 학기 (DECISIONS D38–D40, B16): planner_list_terms, planner_create_term,
// planner_update_term, planner_delete_term, planner_get_timetable,
// planner_put_timetable, planner_list_term_commitments,
// planner_get_semester_settings, planner_save_semester_settings and the
// semester extension ----

type PlannerTerm = import('../../src/lib/types').PlannerTerm;
type PlannerSemesterSettings = import('../../src/lib/types').PlannerSemesterSettings;

export interface PlannerFixtureOptions {
  /**
   * The 학기 extension: listed right after 계획 and on (true) or off (false)
   * in every snapshot the shell reads. Left out, the snapshot has no such
   * extension (as before B16), and the commands still answer.
   */
  semester?: boolean;
  /** The live terms the backend starts with. Classes and exams are appointments (commitments; see plannerClass). */
  terms?: PlannerTerm[];
  /** The stored 학기 switches; migration 049's (on, on, off) otherwise. */
  semesterSettings?: Partial<PlannerSemesterSettings>;
}

/** A term as the backend returns it: 2026-09-01 to 2026-12-21 unless given. */
export function plannerTerm(overrides: Partial<PlannerTerm> = {}): PlannerTerm {
  return {
    id: '01937000-0000-7000-8000-00000000d101', title: '2026년 2학기', start_date: '2026-09-01', end_date: '2026-12-21',
    version: 1, created_at: '2026-08-20T03:00:00.000Z', updated_at: '2026-08-20T03:00:00.000Z', ...overrides,
  };
}

const RULE_DAYS = ['MO', 'TU', 'WE', 'TH', 'FR', 'SA', 'SU'];

/**
 * A class of a term's timetable as the backend stores it (semester.rs): an
 * appointment of kind class whose first occurrence is the first of its
 * weekdays on or after the term's first day, at the row's Seoul wall-clock
 * times, repeating FREQ=WEEKLY;BYDAY=…;UNTIL=<the term's last day>.
 */
export function plannerClass(term: PlannerTerm, row: { id?: string; version?: number; title: string; weekdays: number[]; start: string; end: string; location?: string | null; course_key?: string | null }): PlannerCommitment {
  const days = [...row.weekdays].sort((a, b) => a - b);
  let first = Date.parse(term.start_date + 'T00:00:00Z');
  while (!days.includes(new Date(first).getUTCDay() || 7)) first += 86_400_000;
  const at = (time: string) => new Date(first - 9 * 3_600_000 + (Number(time.slice(0, 2)) * 60 + Number(time.slice(3, 5))) * 60_000).toISOString();
  return plannerCommitment({
    id: row.id ?? '01937000-0000-7000-8000-00000000d201', title: row.title, start_at: at(row.start), end_at: at(row.end),
    rrule: 'FREQ=WEEKLY;BYDAY=' + days.map((day) => RULE_DAYS[day - 1]).join(',') + ';UNTIL=' + term.end_date.replaceAll('-', ''),
    kind: 'class', term_id: term.id, course_key: row.course_key ?? null, location: row.location ?? null, version: row.version ?? 1,
  });
}

// Mirrors src-tauri/src/planner (commands.rs, model/semester.rs, error.rs)
// over the core's app::semester: writes need the planner and then the 학기
// extension (the planner's message first), reads always work; term titles of
// 1 to 40 characters after trimming, terms of 7 to 200 days that share no day,
// versions, a timetable of at most 60 rows written in one go (a row with an id
// must be a class of the term's timetable, at its version; a row that changes
// nothing keeps its version; a class no row names is deleted), new term days
// rewriting every class, and every write that changes appointments moving the
// hours' version. Times are Seoul's (UTC+9, no DST).
async function mockPlannerSemester(page: Page, options: PlannerFixtureOptions) {
  await page.addInitScript(({ options }: { options: PlannerFixtureOptions }) => {
    const pageWindow = window as any;
    const fixture = pageWindow.__plannerFixture;
    const next: (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => Promise<any> = fixture.invoke;
    const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value));
    const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
    const failNext: Record<string, any> = {};
    const failTimes: Record<string, number> = {};
    const terms: any[] = copy(options.terms ?? []).map((term: any) => ({ ...term, deleted: false }));
    const settings: PlannerSemesterSettings = { calendar_view: true, exam_prep: true, overload_alerts: false, ...(options.semesterSettings ?? {}) };
    let semesterOn = options.semester ?? false;
    let sequence = 0;
    const nextId = () => '01937000-0000-7000-8000-' + (0xd300 + ++sequence).toString(16).padStart(12, '0');
    const stamp = () => new Date(Date.now()).toISOString();

    const error = (code: string, message: string, issues: { path: string; message: string }[] = []) => ({ code, message, issues });
    const invalid = (path: string, message: string) => error('validation_failed', message, [{ path, message }]);
    const STALE = '그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.';
    const NO_TERM = '학기를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.';
    const NOT_IN_TIMETABLE = '시간표에 없는 수업이 들어 있습니다. 시간표를 다시 불러온 뒤 저장해 주세요.';
    const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
    const DATE = /^\d{4}-\d{2}-\d{2}$/;
    const CLOCK = /^([01]\d|2[0-4]):[0-5]\d$/;
    const DAY = 86_400_000;
    const SEOUL = 9 * 3_600_000;
    const CODES = ['MO', 'TU', 'WE', 'TH', 'FR', 'SA', 'SU'];
    const dayMs = (date: string) => Date.parse(date + 'T00:00:00Z');
    const validDate = (date: unknown) => typeof date === 'string' && DATE.test(date) && new Date(dayMs(date)).toISOString().startsWith(date);
    const minutes = (time: string) => Number(time.slice(0, 2)) * 60 + Number(time.slice(3, 5));
    const wall = (instant: string) => new Date(Date.parse(instant) + SEOUL).toISOString().slice(11, 16);
    const view = ({ deleted: _, ...item }: any) => copy(item);
    const appointments = (): any[] => fixture.commitmentRows();
    const live = () => terms.filter((term) => !term.deleted).sort((a, b) => a.start_date.localeCompare(b.start_date));
    fixture.liveTerm = (id: string) => terms.some((term) => term.id === id && !term.deleted);

    const termOf = (id: unknown, path = 'term_id') => {
      if (typeof id !== 'string' || !UUID.test(id)) throw invalid(path, '고른 학기를 찾을 수 없습니다. 다시 골라 주세요.');
      const term = terms.find((item) => item.id === id && !item.deleted);
      if (!term) throw error('not_found', NO_TERM);
      return term;
    };
    const versioned = (term: any, expected: number) => {
      if (term.version !== expected) throw error('version_conflict', STALE);
    };
    const checkTitle = (title: unknown) => {
      const trimmed = typeof title === 'string' ? title.trim() : '';
      if (!trimmed || [...trimmed].length > 40) throw invalid('/title', '학기 이름은 1자에서 40자까지 쓸 수 있습니다.');
      return trimmed;
    };
    const checkDates = (start: unknown, end: unknown, id: string | null) => {
      if (!validDate(start)) throw invalid('/start_date', '개강일을 확인해 주세요.');
      if (!validDate(end)) throw invalid('/end_date', '종강일을 확인해 주세요.');
      const days = (dayMs(end as string) - dayMs(start as string)) / DAY + 1;
      if (days < 1) throw invalid('/end_date', '종강일은 개강일보다 늦어야 합니다.');
      if (days < 7 || days > 200) throw invalid('/end_date', '학기는 7일에서 200일 사이로 정해 주세요.');
      if (live().some((term) => term.id !== id && term.start_date <= (end as string) && (start as string) <= term.end_date)) {
        throw invalid('/start_date', '다른 학기와 기간이 겹칩니다. 날짜를 바꿔 주세요.');
      }
    };
    // The classes of a term's timetable, in the order they were made.
    const classes = (termId: string) => appointments().filter((item) => !item.deleted && item.kind === 'class' && item.term_id === termId && item.rrule !== null);
    const weekdaysOf = (rule: string) => (/BYDAY=([A-Z,]+)/.exec(rule)?.[1] ?? '').split(',').map((code) => CODES.indexOf(code) + 1).filter(Boolean);
    const rowOf = (item: any) => {
      const end = wall(item.end_at);
      return { ...view(item), weekdays: weekdaysOf(item.rrule), start: wall(item.start_at), end: end === '00:00' ? '24:00' : end };
    };
    const timetableOf = (term: any) => ({ term: view(term), rows: classes(term.id).map(rowOf) });
    // A class at its weekdays and times in a term: its first occurrence and its rule.
    const placed = (term: any, days: number[], start: string, end: string) => {
      let first = dayMs(term.start_date);
      while (!days.includes(new Date(first).getUTCDay() || 7)) first += DAY;
      const at = (time: string) => new Date(first - SEOUL + minutes(time) * 60_000).toISOString();
      return { start_at: at(start), end_at: at(end), rrule: 'FREQ=WEEKLY;BYDAY=' + days.map((day) => CODES[day - 1]).join(',') + ';UNTIL=' + term.end_date.replaceAll('-', '') };
    };
    const ROW_FIELDS = new Set(['id', 'version', 'title', 'weekdays', 'start', 'end', 'location', 'course_key']);
    const checkRow = (row: any, index: number) => {
      const at = (field: string) => '/rows/' + index + '/' + field;
      // deny_unknown_fields: Tauri refuses the argument before the command runs.
      const unknown = Object.keys(row).find((key) => !ROW_FIELDS.has(key));
      if (unknown) throw 'invalid args rows for command planner_put_timetable: unknown field ' + unknown;
      if (typeof row.title !== 'string' || [...row.title].length < 1 || [...row.title].length > 200) throw invalid(at('title'), '과목 이름은 1자에서 200자까지 쓸 수 있습니다.');
      const days = Array.isArray(row.weekdays) ? row.weekdays : [];
      if (!days.length || new Set(days).size !== days.length || days.some((day: unknown) => !Number.isInteger(day) || (day as number) < 1 || (day as number) > 7)) {
        throw invalid(at('weekdays'), '요일을 하나 이상, 겹치지 않게 골라 주세요.');
      }
      if (typeof row.start !== 'string' || !CLOCK.test(row.start) || minutes(row.start) >= 1440) throw invalid(at('start'), '수업 시작 시각을 확인해 주세요.');
      if (typeof row.end !== 'string' || !CLOCK.test(row.end) || minutes(row.end) > 1440) throw invalid(at('end'), '수업이 끝나는 시각을 확인해 주세요.');
      if (minutes(row.end) <= minutes(row.start)) throw invalid(at('end'), '수업이 끝나는 시각은 시작 시각보다 늦어야 합니다.');
      const location = row.location ?? null;
      if (location !== null && (typeof location !== 'string' || [...location].length < 1 || [...location].length > 60 || !location.trim())) {
        throw invalid(at('location'), '장소는 1자에서 60자까지 쓸 수 있고 빈칸만 쓸 수는 없습니다.');
      }
      const key = row.course_key ?? null;
      if (key !== null && (typeof key !== 'string' || key.length < 1 || key.length > 64 || /\s/.test(key))) {
        throw invalid(at('course_key'), '사이버캠퍼스 강좌 정보가 올바르지 않습니다. 강좌를 다시 골라 주세요.');
      }
      if (row.id !== undefined && (typeof row.id !== 'string' || !UUID.test(row.id))) throw invalid(at('id'), 'expected a UUIDv7 id');
      if (row.version !== undefined && (!Number.isInteger(row.version) || row.version < 1)) throw invalid(at('version'), 'versions start at 1');
    };

    const commands = new Set(['planner_list_terms', 'planner_create_term', 'planner_update_term', 'planner_delete_term', 'planner_get_timetable', 'planner_put_timetable',
      'planner_list_term_commitments', 'planner_get_semester_settings', 'planner_save_semester_settings']);
    const writes = new Set(['planner_create_term', 'planner_update_term', 'planner_delete_term', 'planner_put_timetable', 'planner_save_semester_settings']);
    const baseFailNext = fixture.failNext;
    fixture.failNext = (command: string, failure: any, times: number) => {
      if (!commands.has(command)) return baseFailNext(command, failure, times);
      failNext[command] = failure;
      failTimes[command] = times;
    };
    for (const [command, failure] of Object.entries(options.failNext ?? {})) if (commands.has(command)) fixture.failNext(command, failure, 1);
    fixture.semesterState = () => ({ terms: live().map(view), settings: copy(settings), semester: semesterOn });
    // Another device changed a term: its version moves on; deleted removes it (its classes and exams stay, as a test may want).
    fixture.changeTerm = (id: string, changes: any) => {
      const term = terms.find((item) => item.id === id);
      if (term) Object.assign(term, copy(changes), { version: term.version + 1, updated_at: stamp() });
    };
    fixture.invoke = async (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => {
      if (!commands.has(command)) return next(command, args, extensions);
      if (options.delay) await wait(options.delay);
      const failure = failNext[command];
      if (failure) {
        failTimes[command] -= 1;
        if (failTimes[command] <= 0) { delete failNext[command]; delete failTimes[command]; }
        throw copy(failure);
      }
      if (writes.has(command)) {
        if (!extensions.some((extension) => extension.id === 'planner' && extension.enabled)) throw error('forbidden', '계획 확장 기능이 꺼져 있습니다.');
        if (!semesterOn) throw error('forbidden', '학기 확장 기능이 꺼져 있습니다.');
      }
      switch (command) {
        case 'planner_list_terms': return live().map(view);
        case 'planner_create_term': {
          const input = args.term ?? {};
          const title = checkTitle(input.title);
          checkDates(input.start_date, input.end_date, null);
          const at = stamp();
          const term = { id: nextId(), title, start_date: input.start_date, end_date: input.end_date, version: 1, created_at: at, updated_at: at, deleted: false };
          terms.push(term);
          return view(term);
        }
        case 'planner_update_term': {
          const term = termOf(args.id, 'id');
          const patch = args.patch ?? {};
          const title = patch.title === undefined ? term.title : checkTitle(patch.title);
          const start = patch.start_date ?? term.start_date;
          const end = patch.end_date ?? term.end_date;
          checkDates(start, end, term.id);
          versioned(term, args.expectedVersion);
          const moved = start !== term.start_date || end !== term.end_date;
          Object.assign(term, { title, start_date: start, end_date: end, version: term.version + 1, updated_at: stamp() });
          if (moved) {
            const moving = classes(term.id);
            for (const item of moving) {
              const days = weekdaysOf(item.rrule);
              const last = wall(item.end_at);
              Object.assign(item, placed(term, days, wall(item.start_at), last === '00:00' ? '24:00' : last), { version: item.version + 1, updated_at: stamp() });
            }
            if (moving.length) fixture.changeAvailability({});
          }
          return view(term);
        }
        case 'planner_delete_term': {
          const term = termOf(args.id, 'id');
          versioned(term, args.expectedVersion);
          Object.assign(term, { deleted: true, version: term.version + 1, updated_at: stamp() });
          const gone = appointments().filter((item) => !item.deleted && item.term_id === term.id);
          for (const item of gone) Object.assign(item, { deleted: true, version: item.version + 1, updated_at: stamp() });
          if (gone.length) fixture.changeAvailability({});
          return null;
        }
        case 'planner_get_timetable': return timetableOf(termOf(args.termId));
        case 'planner_list_term_commitments': {
          const term = termOf(args.termId);
          return appointments().filter((item) => !item.deleted && item.term_id === term.id).map(view);
        }
        case 'planner_put_timetable': {
          const rows: any[] = Array.isArray(args.rows) ? args.rows : [];
          rows.forEach(checkRow);
          const term = termOf(args.termId);
          if (rows.length > 60) throw invalid('/rows', '시간표에는 수업을 60줄까지 넣을 수 있습니다.');
          const current = classes(term.id);
          const named = new Set<string>();
          rows.forEach((row, index) => {
            if (row.id === undefined) return;
            if (named.has(row.id)) throw invalid('/rows/' + index + '/id', 'the same class twice');
            named.add(row.id);
            const item = current.find((candidate) => candidate.id === row.id);
            if (!item) throw error('not_found', NOT_IN_TIMETABLE);
            if (item.version !== row.version) throw error('version_conflict', STALE);
          });
          versioned(term, args.expectedVersion);
          let changed = false;
          const at = stamp();
          for (const row of rows) {
            const days = [...row.weekdays].sort((a: number, b: number) => a - b);
            const fields: Record<string, unknown> = { title: row.title, ...placed(term, days, row.start, row.end), location: row.location ?? null, course_key: row.course_key ?? null };
            const item = row.id === undefined ? null : current.find((candidate) => candidate.id === row.id);
            if (!item) {
              appointments().push({ id: fixture.commitmentId(), ...fields, time_zone: 'Asia/Seoul', source: 'manual', kind: 'class', term_id: term.id, version: 1, created_at: at, updated_at: at, deleted: false });
              changed = true;
            } else if (Object.entries(fields).some(([key, value]) => item[key] !== value)) {
              Object.assign(item, fields, { version: item.version + 1, updated_at: at });
              changed = true;
            }
          }
          for (const item of current) {
            if (!named.has(item.id)) {
              Object.assign(item, { deleted: true, version: item.version + 1, updated_at: at });
              changed = true;
            }
          }
          Object.assign(term, { version: term.version + 1, updated_at: at });
          if (changed) fixture.changeAvailability({});
          return timetableOf(term);
        }
        case 'planner_get_semester_settings': return copy(settings);
        case 'planner_save_semester_settings': {
          const input = args.settings ?? {};
          const keys = ['calendar_view', 'exam_prep', 'overload_alerts'];
          if (Object.keys(input).some((key) => !keys.includes(key)) || keys.some((key) => typeof input[key] !== 'boolean')) {
            throw 'invalid args settings for command planner_save_semester_settings';
          }
          Object.assign(settings, input);
          return copy(settings);
        }
        default: throw '테스트에서 예상하지 않은 명령: ' + command;
      }
    };

    // The backend lists semester right after planner (extensions/mod.rs BUILT_IN); fixture.ts knows no such extension.
    if (options.semester === undefined) return;
    const internals = pageWindow.__TAURI_INTERNALS__;
    const calls = pageWindow.__fixture?.calls;
    if (!internals) return;
    const withSemester = (value: any) => {
      if (value && typeof value === 'object' && Array.isArray(value.extensions)) {
        let entry = value.extensions.find((extension: any) => extension.id === 'semester');
        if (!entry) {
          entry = { id: 'semester', display_name: '학기', description: '학기 날짜와 시간표, 시험을 넣어 두면 수업과 시험 시간을 계획에서 비워 둡니다.', available: true };
          value.extensions.splice(value.extensions.findIndex((extension: any) => extension.id === 'planner') + 1, 0, entry);
        }
        entry.enabled = semesterOn;
      }
      return value;
    };
    const base = internals.invoke;
    internals.invoke = async (command: string, args: any = {}, ...rest: unknown[]) => {
      if (command === 'set_extension' && args.id === 'semester') {
        calls?.push({ command, args: copy(args) });
        semesterOn = Boolean(args.enabled);
        // Answered with the snapshot, leaving no extra call in the log.
        const snapshot = base('get_snapshot', {});
        calls?.pop();
        return withSemester(await snapshot);
      }
      return withSemester(await base(command, args, ...rest));
    };
  }, { options });
}

/** The live terms, the stored switches and whether the 학기 extension is on. */
export async function plannerSemesterState(page: Page): Promise<{ terms: PlannerTerm[]; settings: PlannerSemesterSettings; semester: boolean }> {
  return page.evaluate(() => (window as any).__plannerFixture.semesterState());
}

/** Another device changed a term (its version moves on); deleted: true removes it. */
export async function changePlannerTerm(page: Page, id: string, changes: Partial<PlannerTerm> & { deleted?: boolean }) {
  await page.evaluate(({ id, changes }) => (window as any).__plannerFixture.changeTerm(id, changes), { id, changes });
}

// ---- 시험 준비: planner_prepare_exam_reviews (B17, A18; DECISIONS D43) ----

// Mirrors src-tauri/src/planner (commands.rs prepare_exam_reviews,
// model/exam.rs, error.rs) over the core's app::exams::prepare_reviews: the
// gates (계획, 학기, then the 시험 준비 switch), the checks in the core's order
// with the Korean messages, then for each exam a goal '<과목> 시험 준비' that
// names it (exam_commitment_id) and a task per step (the default outline, or a
// template's steps), titled '<과목> <단계>', due at the exam's start,
// splittable, priority 3, each waiting for the steps before it, with its share
// of the study minutes (split_study_minutes) as a personal estimate; and the
// plan request from the first day of study (00:00 in Seoul, or now) to the last
// exam's start. Exams are the appointment mock's rows and templates the
// template mock's; the goals join the intake mock's (planner_list_goals and the
// {goal_id} scope see them). The tasks go through the base mock's task and
// estimate commands.
async function mockPlannerExams(page: Page) {
  await page.addInitScript(() => {
    const fixture = (window as any).__plannerFixture;
    const next: (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => Promise<any> = fixture.invoke;
    const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value));
    const failNext: Record<string, any> = {};
    const failTimes: Record<string, number> = {};
    let sequence = 0;
    const nextId = () => '01937000-0000-7000-8000-' + (0xc800 + ++sequence).toString(16).padStart(12, '0');
    const error = (code: string, message: string, issues: { path: string; message: string }[] = []) => ({ code, message, issues });
    const invalid = (path: string, message: string) => error('validation_failed', message, [{ path, message }]);
    const COMMAND = 'planner_prepare_exam_reviews';
    const MINUTE = 60_000;
    const DAY = 1_440 * MINUTE;
    const SEOUL = 540 * MINUTE;
    const DATE = /^\d{4}-\d{2}-\d{2}$/;
    const OUTLINE = [
      { key: 's1', title: '개념 정리', weight: 40, depends_on: [] as string[] },
      { key: 's2', title: '문제 풀이', weight: 40, depends_on: ['s1'] },
      { key: 's3', title: '최종 복습', weight: 20, depends_on: ['s2'] },
    ];
    const localDate = (ms: number) => new Date(ms + SEOUL).toISOString().slice(0, 10);
    // split_study_minutes: the five-minute grid, largest remainder, at least one grid step each, adding up exactly.
    const split = (weights: number[], minutes: number): number[] | null => {
      const units = minutes / 5;
      if (!weights.length || weights.some((weight) => weight <= 0) || minutes % 5 || units < weights.length) return null;
      const total = weights.reduce((sum, weight) => sum + weight, 0);
      const parts = weights.map((weight) => Math.max(1, Math.floor(units * weight / total)));
      const behind = (index: number) => units * weights[index] - parts[index] * total;
      let sum = parts.reduce((all, part) => all + part, 0);
      while (sum < units) {
        let best = 0;
        for (let index = 1; index < parts.length; index++) if (behind(index) > behind(best)) best = index;
        parts[best] += 1;
        sum += 1;
      }
      while (sum > units) {
        let pick = -1;
        for (let index = 0; index < parts.length; index++) if (parts[index] > 1 && (pick < 0 || behind(index) <= behind(pick))) pick = index;
        if (pick < 0) return null;
        parts[pick] -= 1;
        sum -= 1;
      }
      return parts.map((part) => part * 5);
    };

    const baseFailNext = fixture.failNext;
    fixture.failNext = (command: string, failure: any, times: number) => {
      if (command !== COMMAND) return baseFailNext(command, failure, times);
      failNext[command] = failure;
      failTimes[command] = times;
    };
    fixture.invoke = async (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => {
      if (command !== COMMAND) return next(command, args, extensions);
      const failure = failNext[command];
      if (failure) {
        failTimes[command] -= 1;
        if (failTimes[command] <= 0) { delete failNext[command]; delete failTimes[command]; }
        throw copy(failure);
      }
      if (!extensions.some((extension) => extension.id === 'planner' && extension.enabled)) throw error('forbidden', '계획 확장 기능이 꺼져 있습니다.');
      const semester = fixture.semesterState();
      if (!semester.semester) throw error('forbidden', '학기 확장 기능이 꺼져 있습니다.');
      if (!semester.settings.exam_prep) throw error('forbidden', '시험 준비가 꺼져 있습니다. 설정 › 학기에서 켜 주세요.');
      const request = args.request ?? {};
      const exams: any[] = Array.isArray(request.exams) ? request.exams : [];
      if (!exams.length || exams.length > 12) throw invalid('/exams', '시험은 1개에서 12개까지 고를 수 있습니다.');
      exams.forEach((input, index) => {
        const minutes = input.study_minutes;
        if (!Number.isInteger(minutes) || minutes < 30 || minutes > 6_000 || minutes % 5) {
          throw invalid('/exams/' + index + '/study_minutes', '공부 시간은 30분에서 6,000분까지 5분 단위로 정해 주세요.');
        }
        if (exams.slice(0, index).some((other) => other.exam_id === input.exam_id)) throw invalid('/exams/' + index + '/exam_id', '같은 시험을 두 번 골랐습니다.');
      });
      const startDate: string | null = request.start_date ?? null;
      if (startDate !== null && !(DATE.test(startDate) && new Date(startDate + 'T00:00:00Z').toISOString().startsWith(startDate))) {
        throw invalid('/start_date', '공부 시작일을 확인해 주세요.');
      }
      const now = Date.now();
      const sized = exams.map((input, index) => {
        const exam = fixture.commitmentRows().find((item: any) => item.id === input.exam_id && !item.deleted);
        if (!exam) throw error('not_found', '고른 시험을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.');
        if (exam.kind !== 'exam') throw invalid('/exams/' + index + '/exam_id', '시험이 아닌 약속은 준비할 수 없습니다.');
        if (Date.parse(exam.start_at) <= now) throw invalid('/exams/' + index + '/exam_id', '이미 시작한 시험은 준비할 수 없습니다.');
        let steps = OUTLINE;
        if (input.template_id) {
          const template = fixture.templateState().find((item: any) => item.id === input.template_id);
          if (!template) throw error('not_found', '고른 틀을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.');
          steps = template.steps.map((step: any) => ({ key: step.key, title: step.title, weight: Math.max(1, step.estimate.p50_minutes), depends_on: step.depends_on }));
        }
        if (!steps.length) throw invalid('/exams/' + index + '/template_id', '단계가 없는 틀입니다. 다른 틀을 골라 주세요.');
        const parts = split(steps.map((step) => step.weight), input.study_minutes);
        if (!parts) {
          throw invalid('/exams/' + index + '/study_minutes', '공부 시간이 짧아 단계마다 5분씩 나눌 수 없습니다. 공부 시간을 늘리거나 단계가 적은 틀을 골라 주세요.');
        }
        if (fixture.intakeState().goals.some((goal: any) => goal.exam_commitment_id === exam.id && goal.status === 'active')) {
          throw error('illegal_transition', '이미 준비를 시작한 시험입니다. 만들어 둔 할 일로 계획을 세워 주세요.');
        }
        return { exam, steps, parts };
      });
      if (sized.reduce((sum, item) => sum + item.steps.length, 0) > 100) throw invalid('/exams', '한 번에 준비할 할 일이 100개를 넘습니다. 시험을 나눠서 준비해 주세요.');
      const named = startDate !== null;
      const path = named ? '/start_date' : '/exams';
      const starts = sized.map((item) => Date.parse(item.exam.start_at));
      const first = Math.min(...starts);
      const day = startDate ?? new Date(Date.parse(localDate(first) + 'T00:00:00Z') - 14 * DAY).toISOString().slice(0, 10);
      const start = Math.ceil(Math.max(Date.parse(day + 'T00:00:00Z') - SEOUL, now) / MINUTE) * MINUTE;
      const end = Math.floor(Math.max(...starts) / MINUTE) * MINUTE;
      if (start >= Math.floor(first / MINUTE) * MINUTE) {
        throw invalid(path, named ? '공부 시작일은 첫 시험 전이어야 합니다.' : '첫 시험이 너무 가까워 공부할 시간이 없습니다. 시험을 다시 골라 주세요.');
      }
      if (end - start > 366 * DAY) {
        throw invalid(path, named ? '공부 시작일부터 마지막 시험까지 366일을 넘을 수 없습니다. 시작일을 늦춰 주세요.' : '첫 공부일부터 마지막 시험까지 366일을 넘습니다. 시험을 나눠서 준비해 주세요.');
      }
      const reviews: any[] = [];
      for (const { exam, steps, parts } of sized) {
        const made: Record<string, any> = {};
        const tasks: any[] = [];
        for (const [index, step] of steps.entries()) {
          const task = await next('planner_create_task', { task: {
            title: exam.title + ' ' + step.title, due_at: exam.start_at, splittable: true, priority: 3,
            depends_on: step.depends_on.map((key: string) => made[key]?.id).filter(Boolean),
          } }, extensions);
          made[step.key] = await next('planner_set_task_estimate', { id: task.id, estimate: { p50_minutes: parts[index] }, expectedVersion: task.version }, extensions);
          tasks.push(made[step.key]);
        }
        const goal = { id: nextId(), title: exam.title + ' 시험 준비', status: 'active', exam_commitment_id: exam.id, created_at: new Date(now).toISOString(), task_ids: tasks.map((task) => task.id) };
        fixture.addGoal(goal);
        const { deleted: _, ...shown } = exam;
        reviews.push({ exam: copy(shown), goal: copy(goal), tasks });
      }
      return {
        reviews,
        plan: { scope: { task_ids: reviews.flatMap((review) => review.tasks.map((task: any) => task.id)) }, horizon: { start: new Date(start).toISOString(), end: new Date(end).toISOString() } },
      };
    };
  });
}

/** Prepares exams behind the screen's back, as another device would (planner_prepare_exam_reviews with the planner on). */
export async function prepareExamsElsewhere(page: Page, request: { exams: { exam_id: string; study_minutes: number; template_id?: string | null }[]; start_date?: string | null }) {
  return page.evaluate((request) => (window as any).__plannerFixture.invoke('planner_prepare_exam_reviews', { request }, [{ id: 'planner', enabled: true }]), request);
}

// ---- 학기 보기: planner_term_overview (B17, A19; DECISIONS D42) and the
// 과부하 주 alert's planner_overload_alert_activation and
// planner://overload-alert-clicked (B21) ----

type PlannerOverviewWeek = import('../../src/lib/types').PlannerOverviewWeek;
type PlannerTermOverview = import('../../src/lib/types').PlannerTermOverview;

export interface PlannerFixtureOptions {
  /**
   * What planner_term_overview reads for a week, by its Monday. A week not
   * named owes nothing and has 20 hours from now on (none once past); its
   * load and level follow from its minutes unless given, and its exams are
   * the appointment mock's exams that start in it unless exam_count is given.
   */
  overviewWeeks?: Record<string, Partial<PlannerOverviewWeek>>;
  /** The overview's own fields (undated tasks, the estimate basis, what the counts drew from). */
  overview?: Partial<Omit<PlannerTermOverview, 'term' | 'weeks' | 'time_zone'>>;
  /** A 과부하 주 alert clicked before the window listened, by its week's Monday: the activation command hands it over once. */
  pendingOverloadAlert?: string;
}

// Mirrors src-tauri/src/planner (commands.rs, overview.rs, model/overview.rs)
// at the IPC boundary: the term named (`termId`: an id the semester mock does
// not hold is not_found, a malformed one an issue at term_id), else the live
// term today (Seoul) falls in, else the 16 weeks from this one; a term's weeks
// run from the week of its first day to the week of its last, Monday to
// Sunday. It reads with every extension off. The week minutes are the test's
// (overviewWeeks); the level follows the core's thresholds (tight from 0.85,
// overloaded above 1.0 or work without time). The activation command and the
// event are the block reminders' (mockPlannerReminders), returned only while
// the planner and 학기 extensions are on. "Now" is the page's clock.
async function mockPlannerOverview(page: Page, options: PlannerFixtureOptions) {
  await page.addInitScript(({ options }: { options: PlannerFixtureOptions }) => {
    const EVENT = 'planner://overload-alert-clicked';
    const fixture = (window as any).__plannerFixture;
    const internals = (window as any).__TAURI_INTERNALS__;
    const next: (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => Promise<any> = fixture.invoke;
    const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value));
    const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
    const failNext: Record<string, any> = {};
    const failTimes: Record<string, number> = {};
    const error = (code: string, message: string, issues: { path: string; message: string }[] = []) => ({ code, message, issues });
    const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
    const DAY = 86_400_000;
    const SEOUL = 9 * 3_600_000;
    const COMMAND = 'planner_term_overview';
    const ACTIVATION = 'planner_overload_alert_activation';
    const dayMs = (date: string) => Date.parse(date + 'T00:00:00Z');
    const dateOf = (ms: number) => new Date(ms).toISOString().slice(0, 10);
    const seoulDay = (instant: number) => dateOf(instant + SEOUL);
    const monday = (date: string) => dateOf(dayMs(date) - ((new Date(dayMs(date)).getUTCDay() + 6) % 7) * DAY);

    let handler: number | null = null;
    let pending: string | null = options.pendingOverloadAlert ?? null;
    let eventId = 0;
    const callbacks = new Map<number, (event: { event: string; id: number; payload: unknown }) => void>();
    if (internals) {
      const transform = internals.transformCallback;
      internals.transformCallback = (callback: any, once?: boolean) => {
        const id = transform(callback, once);
        callbacks.set(id, callback);
        return id;
      };
      const invoke = internals.invoke;
      internals.invoke = (command: string, args: any = {}, invokeOptions?: unknown) => {
        if (command === 'plugin:event|listen' && args.event === EVENT) handler = args.handler;
        if (command === 'plugin:event|unlisten' && args.event === EVENT) handler = null;
        return invoke(command, args, invokeOptions);
      };
    }
    // A click on a 과부하 주 alert; `keepPending` also leaves it for the activation command.
    fixture.emitOverloadAlert = (week: string, keepPending = false) => {
      if (keepPending) pending = week;
      if (handler !== null) callbacks.get(handler)?.({ event: EVENT, id: ++eventId, payload: week });
    };
    fixture.overloadAlertListening = () => handler !== null;

    const week = (number: number, start: string, today: string) => {
      const end = dateOf(dayMs(start) + 6 * DAY);
      const phase = end < today ? 'past' : start <= today ? 'current' : 'ahead';
      const exams = fixture.commitmentRows().filter((item: any) => !item.deleted && item.kind === 'exam'
        && start <= seoulDay(Date.parse(item.start_at)) && seoulDay(Date.parse(item.start_at)) <= end).length;
      const given: Partial<PlannerOverviewWeek> = (options.overviewWeeks ?? {})[start] ?? {};
      const available = phase === 'past' ? 0 : 1_200;
      const shown: any = {
        number, start, end, phase, open_min: available, available_min: available, planned_min: 0, done_min: 0, remaining_min: 0,
        unestimated_count: 0, exam_count: exams, assignment_count: 0, notice_deadline_count: 0, academic_event_count: 0, ...given,
      };
      const work = shown.planned_min + shown.remaining_min;
      if (!('load' in given)) shown.load = shown.available_min > 0 ? work / shown.available_min : null;
      if (!('level' in given)) {
        shown.level = shown.available_min > 0
          ? shown.load > 1 ? 'overloaded' : shown.load >= 0.85 ? 'tight' : 'clear'
          : work > 0 ? 'overloaded' : 'clear';
      }
      return shown as PlannerOverviewWeek;
    };

    const baseFailNext = fixture.failNext;
    fixture.failNext = (command: string, failure: any, times: number) => {
      if (command !== COMMAND) return baseFailNext(command, failure, times);
      failNext[command] = failure;
      failTimes[command] = times;
    };
    if (options.failNext?.[COMMAND]) fixture.failNext(COMMAND, options.failNext[COMMAND], 1);
    fixture.invoke = async (command: string, args: any, extensions: { id: string; enabled: boolean }[]) => {
      if (command === ACTIVATION) {
        const week = pending;
        pending = null;
        const plannerOn = extensions.some((extension) => extension.id === 'planner' && extension.enabled);
        return week && plannerOn && fixture.semesterState().semester ? week : null;
      }
      if (command !== COMMAND) return next(command, args, extensions);
      if (options.delay) await wait(options.delay);
      const failure = failNext[command];
      if (failure) {
        failTimes[command] -= 1;
        if (failTimes[command] <= 0) { delete failNext[command]; delete failTimes[command]; }
        throw copy(failure);
      }
      const today = seoulDay(Date.now());
      const terms: any[] = fixture.semesterState().terms;
      let term: any = null;
      if (args.termId !== undefined && args.termId !== null) {
        if (typeof args.termId !== 'string' || !UUID.test(args.termId)) {
          throw error('validation_failed', '고른 학기를 찾을 수 없습니다. 다시 골라 주세요.', [{ path: 'term_id', message: '고른 학기를 찾을 수 없습니다. 다시 골라 주세요.' }]);
        }
        term = terms.find((item) => item.id === args.termId);
        if (!term) throw error('not_found', '학기를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.');
      } else {
        term = terms.find((item) => item.start_date <= today && today <= item.end_date) ?? null;
      }
      const first = monday(term ? term.start_date : today);
      const count = term ? (dayMs(monday(term.end_date)) - dayMs(first)) / (7 * DAY) + 1 : 16;
      const weeks = Array.from({ length: count }, (_, index) => week(index + 1, dateOf(dayMs(first) + index * 7 * DAY), today));
      return copy({
        term, time_zone: 'Asia/Seoul', risk_level: 'p50', weeks, undated_count: 0, undated_min: 0,
        assignments_counted: false, all_notice_deadlines: false, academic_events_counted: false, ...(options.overview ?? {}),
      });
    };
  }, { options });
}

/** Clicks a 과부하 주 alert: the window hears the event (and, with `keepPending`, the activation command still holds it). */
export async function emitOverloadAlert(page: Page, week: string, keepPending = false) {
  await page.evaluate(({ week, keepPending }) => (window as any).__plannerFixture.emitOverloadAlert(week, keepPending), { week, keepPending });
}

/** Whether the window listens for 과부하 주 alert clicks. */
export async function overloadAlertListening(page: Page): Promise<boolean> {
  return page.evaluate(() => (window as any).__plannerFixture.overloadAlertListening());
}
