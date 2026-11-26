<script lang="ts" module>
  /**
   * What opens 시험 준비: the term whose exams it offers, and an exam to pick
   * first (the 학기 보기 names one; 설정 › 학기 names none).
   */
  export interface ExamPrepRequest {
    term: { id: string; title: string };
    exam_id?: string;
  }
</script>

<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { PlannerAvailability, PlannerBlock, PlannerBlockPage, PlannerBlockQuery, PlannerCommitment, PlannerError, PlannerExamReviewInput, PlannerExamReviews, PlannerGoal, PlannerGoalPage, PlannerPlan, PlannerPlanCreate, PlannerPlanVersion, PlannerTask, PlannerTemplate, PlannerTemplatePage, PlannerViolation } from './types';
  import { clock } from './clock.svelte';
  import { addDays, blockTime, dayLabel, durationLabel, instantLabel, planHorizon, plannerError, plannerErrorCode, plannerIssues, policies, spanLabel, systemZone, violationText, zonedInstant, zonedParts } from './planner';
  import Icon from './Icon.svelte';
  import PlanCandidates from './PlanCandidates.svelte';
  import SheetClose from './SheetClose.svelte';
  import { fade } from './motion';

  // 시험 준비 (PHASE4-PLAN §2.5, DECISIONS D43): the dialog App opens from the
  // exam list of 설정 › 학기 (and, later, the 학기 보기). Stages: 시험 (the
  // term's exams not started yet, picked by the person) → 공부 시간 (per exam
  // the minutes of study, chosen from 3, 6 or 10 hours or typed, never filled
  // in by itself, and the steps: the default outline or a saved 틀) → 시작일
  // (the first day of study, 14 days before the first exam unless that has
  // passed, and what will be made) → 일정안 (the existing candidates and
  // approval, PlanCandidates) → 완료. Nothing is stored before 할 일 만들기,
  // which makes every exam's goal and tasks in one write
  // (planner_prepare_exam_reviews) and answers with the plan request
  // (planner_create_plan's plan, unchanged). From then on the tasks stay,
  // whether a candidate is approved or not. An exam a live goal already
  // prepares for (its exam_commitment_id) is not offered again: its row says
  // when its next block is, or offers 일정 잡기 for that goal's open tasks
  // (the {goal_id} scope) when none is planned; the backend refuses a second
  // preparation (409) and the list is read again.
  let { request, onclose, onprepared, onscheduled, ontodos, ontoday, onsettings }: {
    request: ExamPrepRequest;
    onclose: () => void;
    // 할 일 만들기 made goals and tasks.
    onprepared: () => void;
    // A candidate was approved: its blocks are in force.
    onscheduled: () => void;
    // Each closes the dialog and opens 할 일, 오늘 or 설정 › 계획.
    ontodos: () => void;
    ontoday: () => void;
    onsettings: () => void;
  } = $props();

  type Stage = 'exams' | 'study' | 'start' | 'schedule' | 'done';
  interface Study { minutes: number | null; custom: boolean; hours: number | null; extra: string; template: string }
  interface Step { title: string; minutes: number }

  const progress: [Stage, string][] = [['exams', '시험'], ['study', '공부 시간'], ['start', '시작일'], ['schedule', '일정안']];
  const MINUTE = 60_000;
  const DAY = 1_440 * MINUTE;
  const MAX_EXAMS = 12;
  const MAX_TASKS = 100;
  const MIN_STUDY = 30;
  const MAX_STUDY = 6_000;
  const LEAD_DAYS = 14;
  const CHOICES = [180, 360, 600];
  // The default outline (crates/planner/domain exam.rs): its shares only count as proportions.
  const OUTLINE: { title: string; weight: number }[] = [{ title: '개념 정리', weight: 40 }, { title: '문제 풀이', weight: 40 }, { title: '최종 복습', weight: 20 }];
  const HOURS_CHANGED = '그사이 가용 시간이나 약속이 바뀌어 일정안을 다시 만들었습니다. 확인한 뒤 다시 골라 주세요.';
  const PLAN_CHANGED = '그사이 다른 곳에서 일정안이 바뀌어 다시 불러왔습니다. 확인한 뒤 다시 골라 주세요.';

  let dialog: HTMLDialogElement;
  let heading = $state<HTMLHeadingElement>();
  let stage = $state<Stage>('exams');
  let loading = $state(true);
  let loadFailed = $state(false);
  let busy = $state(false);
  let error = $state('');
  let feedback = $state('');
  let zone = $state(systemZone());
  let hours = $state<PlannerAvailability | null>(null);
  let now = $state(Date.now());
  // The term's exams by start, the goals (to find those a preparation made), the open tasks, the planned blocks ahead
  // (null when they could not be read: no goal then offers 일정 잡기, which could plan its tasks twice) and the saved 틀.
  let exams = $state<PlannerCommitment[]>([]);
  let goals = $state<PlannerGoal[]>([]);
  let open = $state<PlannerTask[]>([]);
  let ahead = $state<PlannerBlock[] | null>([]);
  let templates = $state<PlannerTemplate[]>([]);
  // The exams picked, in the list's order, and each one's study.
  let chosen = $state<string[]>([]);
  let studies = $state<Record<string, Study>>({});
  // 다음 was pressed on 공부 시간: every exam's problem shows, not only those already touched.
  let attempted = $state(false);
  // What the backend said of an exam's study (its path), by exam id.
  let studyErrors = $state<Record<string, string>>({});
  let startDate = $state('');
  // The exams the start date was last defaulted for.
  let startFor = '';
  let startError = $state('');
  // 일정안: what is scheduled (the tasks a preparation made, or a prepared goal's open tasks) and the request.
  let made = $state<PlannerTask[]>([]);
  let madeExams = $state(0);
  let goal = $state<{ id: string; title: string } | null>(null);
  let planRequest = $state<PlannerPlanCreate | null>(null);
  let plan = $state<PlannerPlan | null>(null);
  let picked = $state<string | null>(null);
  let violations = $state<PlannerViolation[]>([]);
  let scheduled = $state<PlannerPlanVersion | null>(null);
  let opener: HTMLElement | null = null;
  let closing = false;
  let disposed = false;

  let today = $derived(zonedParts(now, zone).date);
  // A live active goal a preparation made, by exam (the newest when there are several).
  let preparedBy = $derived(new Map(goals.filter((item) => item.status === 'active' && item.exam_commitment_id).reverse()
    .map((item) => [item.exam_commitment_id as string, item])));
  let upcoming = $derived(exams.filter((exam) => Date.parse(exam.start_at) > now));
  let offered = $derived(upcoming.filter((exam) => !preparedBy.has(exam.id)));
  let prepared = $derived(upcoming.filter((exam) => preparedBy.has(exam.id)));
  let started = $derived(exams.filter((exam) => Date.parse(exam.start_at) <= now && !preparedBy.has(exam.id)).length);
  let picks = $derived(chosen.map((id) => exams.find((exam) => exam.id === id)).filter((exam): exam is PlannerCommitment => Boolean(exam)));
  let usable = $derived(templates.filter((template) => template.steps.length > 0));
  let shares = $derived(Object.fromEntries(picks.map((exam) => [exam.id, stepsOf(exam.id)])));
  let problems = $derived(Object.fromEntries(picks.map((exam) => [exam.id, studyProblem(exam.id)])));
  let taskCount = $derived(picks.reduce((sum, exam) => sum + stepCount(exam.id), 0));
  let tooMany = $derived(taskCount > MAX_TASKS);
  let firstStart = $derived(picks.length ? Math.min(...picks.map((exam) => Date.parse(exam.start_at))) : 0);
  let lastStart = $derived(picks.length ? Math.max(...picks.map((exam) => Date.parse(exam.start_at))) : 0);
  // The last day study can start on: the day of the minute before the first exam.
  let latestStart = $derived(picks.length ? zonedParts(firstStart - MINUTE, zone).date : '');
  let studyStart = $derived(/^\d{4}-\d{2}-\d{2}$/.test(startDate) ? Math.ceil(Math.max(Date.parse(zonedInstant(startDate, '00:00', zone)), now) / MINUTE) * MINUTE : NaN);
  let startProblem = $derived.by(() => {
    if (!/^\d{4}-\d{2}-\d{2}$/.test(startDate) || Number.isNaN(studyStart)) return '공부 시작일을 골라 주세요.';
    if (startDate < today) return '공부 시작일은 오늘부터 고를 수 있습니다.';
    if (startDate > latestStart || studyStart >= Math.floor(firstStart / MINUTE) * MINUTE) return '공부 시작일은 첫 시험 전이어야 합니다.';
    if (Math.floor(lastStart / MINUTE) * MINUTE - studyStart > 366 * DAY) return '공부 시작일부터 마지막 시험까지 366일을 넘을 수 없습니다. 시작일을 늦춰 주세요.';
    return '';
  });
  let total = $derived(picks.reduce((sum, exam) => sum + (minutesOf(exam.id) ?? 0), 0));
  // Without a weekly window (or an extra day) there is no time to plan in.
  let noHours = $derived(hours !== null && !hours.rules.length && !hours.exceptions.some((day) => day.kind === 'extra'));
  let titles = $derived(Object.fromEntries(made.map((task) => [task.id, task.title])));
  let choice = $derived(plan?.candidates.find((candidate) => candidate.id === picked) ?? null);
  let approvable = $derived(plan?.candidates.some((candidate) => candidate.feasible) ?? false);
  let shortage = $derived(Math.ceil(plan?.candidates[0]?.capacity_deficit_min ?? 0));
  let first = $derived([...scheduled?.blocks ?? []].sort((a, b) => a.start_at.localeCompare(b.start_at))[0] ?? null);
  let current = $derived(progress.findIndex(([id]) => id === stage));

  onMount(() => {
    opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    dialog.showModal();
    void load(true);
    return () => { disposed = true; };
  });

  // The hours (the zone of every day and time here), the term's exams, the goals, open tasks and blocks that say which
  // exams are prepared and how far, and the saved 틀. Only the exams and goals are needed; the rest falls back.
  async function load(initial = false) {
    loading = true;
    loadFailed = false;
    error = '';
    try {
      const [hoursRead, listed, goalList, openTasks, blocks, saved] = await Promise.all([
        invoke<PlannerAvailability>('planner_get_availability').catch(() => null),
        invoke<PlannerCommitment[]>('planner_list_term_commitments', { termId: request.term.id }),
        allGoals(),
        invoke<PlannerTask[]>('planner_list_open_tasks').catch(() => [] as PlannerTask[]),
        blocksAhead().catch(() => null),
        allTemplates().catch(() => [] as PlannerTemplate[]),
      ]);
      if (disposed) return;
      if (hoursRead) { hours = hoursRead; zone = hoursRead.time_zone; }
      now = Date.now();
      exams = listed.filter((item) => item.kind === 'exam').sort((a, b) => Date.parse(a.start_at) - Date.parse(b.start_at));
      goals = goalList;
      open = openTasks;
      ahead = blocks;
      templates = saved;
      // Picks still offered stay; the first time, the exam asked for (or the only one) is picked.
      chosen = chosen.filter((id) => offered.some((exam) => exam.id === id));
      if (initial) {
        const asked = request.exam_id ? offered.find((exam) => exam.id === request.exam_id) : undefined;
        if (asked) chosen = [asked.id];
        else if (!request.exam_id && offered.length === 1) chosen = [offered[0].id];
      }
      for (const exam of offered) studies[exam.id] ??= { minutes: null, custom: false, hours: null, extra: '0', template: '' };
      // A 틀 deleted (or emptied) meanwhile is no longer offered: its exams go back to the default outline.
      for (const study of Object.values(studies)) if (study.template && !saved.some((template) => template.id === study.template && template.steps.length)) study.template = '';
    } catch (reason) {
      if (disposed) return;
      loadFailed = true;
      error = plannerError(reason);
    } finally {
      if (!disposed) loading = false;
    }
    if (initial) await focusHeading();
  }

  async function allGoals(): Promise<PlannerGoal[]> {
    const items: PlannerGoal[] = [];
    let cursor: string | null = null;
    do {
      const query: { limit: number; cursor?: string } = cursor ? { limit: 100, cursor } : { limit: 100 };
      const page: PlannerGoalPage = await invoke<PlannerGoalPage>('planner_list_goals', { query });
      items.push(...page.items);
      cursor = page.next_cursor;
    } while (cursor);
    return items;
  }

  async function allTemplates(): Promise<PlannerTemplate[]> {
    const items: PlannerTemplate[] = [];
    let cursor: string | null = null;
    do {
      const query: { limit: number; cursor?: string } = cursor ? { limit: 100, cursor } : { limit: 100 };
      const page: PlannerTemplatePage = await invoke<PlannerTemplatePage>('planner_list_templates', { query });
      items.push(...page.items);
      cursor = page.next_cursor;
    } while (cursor);
    return items;
  }

  // Every planned block not over yet, from now through the longest span one read allows.
  async function blocksAhead(): Promise<PlannerBlock[]> {
    const from = Date.now();
    const query: PlannerBlockQuery = { from: new Date(from).toISOString(), to: new Date(from + 366 * DAY).toISOString(), limit: 500 };
    const items: PlannerBlock[] = [];
    let cursor: string | null = null;
    do {
      const page: PlannerBlockPage = await invoke<PlannerBlockPage>('planner_list_blocks', { query: cursor ? { ...query, cursor } : query });
      items.push(...page.items);
      cursor = page.next_cursor;
    } while (cursor);
    return items.filter((block) => block.status === 'planned').sort((a, b) => a.start_at.localeCompare(b.start_at));
  }

  async function focusHeading() {
    await tick();
    heading?.focus();
  }

  function examTime(exam: PlannerCommitment): string {
    const time = blockTime(exam.start_at, exam.end_at, exam.time_zone, clock.format);
    return dayLabel(time.date) + ' ' + time.time;
  }

  function examDay(exam: PlannerCommitment): string {
    return dayLabel(zonedParts(Date.parse(exam.start_at), exam.time_zone).date);
  }

  // ---- 시험 ----

  function toggle(id: string) {
    if (busy) return;
    if (chosen.includes(id)) chosen = chosen.filter((item) => item !== id);
    else if (chosen.length < MAX_EXAMS) chosen = offered.filter((exam) => exam.id === id || chosen.includes(exam.id)).map((exam) => exam.id);
    error = '';
  }

  // A prepared exam's state: its tasks all done, its next block, or nothing planned (일정 잡기 then).
  function standing(exam: PlannerCommitment): { tasks: PlannerTask[]; line: string; schedulable: boolean } {
    const owner = preparedBy.get(exam.id)!;
    const tasks = owner.task_ids.map((id) => open.find((task) => task.id === id)).filter((task): task is PlannerTask => Boolean(task));
    if (!tasks.length) return { tasks, line: '준비한 할 일을 모두 끝냈습니다.', schedulable: false };
    if (ahead === null) return { tasks, line: '일정을 확인하지 못했습니다. 할 일 페이지에서 확인해 주세요.', schedulable: false };
    const block = ahead.find((item) => owner.task_ids.includes(item.task_id));
    if (block) return { tasks, line: Date.parse(block.start_at) <= now ? '지금 블록 진행 중' : '다음 블록 ' + instantLabel(block.start_at, zone, clock.format), schedulable: false };
    return { tasks, line: '남은 할 일 ' + tasks.length + '개 · 일정 없음', schedulable: true };
  }

  async function toStudy(event: SubmitEvent) {
    event.preventDefault();
    if (busy || !picks.length) return;
    error = '';
    feedback = '';
    stage = 'study';
    await focusHeading();
  }

  // ---- 공부 시간 ----

  function minutesOf(id: string): number | null {
    const study = studies[id];
    if (!study) return null;
    if (!study.custom) return study.minutes;
    // An emptied number field binds null (or undefined).
    if (typeof study.hours !== 'number' || !Number.isInteger(study.hours) || study.hours < 0) return null;
    return study.hours * 60 + Number(study.extra);
  }

  function weightsOf(id: string): { title: string; weight: number }[] {
    const template = studies[id]?.template ? templates.find((item) => item.id === studies[id].template) : undefined;
    return template ? template.steps.map((step) => ({ title: step.title, weight: Math.max(1, step.estimate.p50_minutes) })) : OUTLINE;
  }

  function stepCount(id: string): number {
    return weightsOf(id).length;
  }

  // The study split over the steps as the backend splits it (split_study_minutes): on the five-minute grid, by largest
  // remainder, every step at least five minutes and the parts adding up exactly. Null when it cannot be split.
  function split(weights: number[], minutes: number): number[] | null {
    const grid = 5;
    if (!weights.length || weights.some((weight) => weight <= 0) || minutes % grid) return null;
    const units = minutes / grid;
    if (units < weights.length) return null;
    const sum = weights.reduce((all, weight) => all + weight, 0);
    const parts = weights.map((weight) => Math.max(1, Math.floor(units * weight / sum)));
    const behind = (index: number) => units * weights[index] - parts[index] * sum;
    let have = parts.reduce((all, part) => all + part, 0);
    while (have < units) {
      let best = 0;
      for (let index = 1; index < parts.length; index++) if (behind(index) > behind(best)) best = index;
      parts[best] += 1;
      have += 1;
    }
    while (have > units) {
      let pick = -1;
      for (let index = 0; index < parts.length; index++) if (parts[index] > 1 && (pick < 0 || behind(index) <= behind(pick))) pick = index;
      if (pick < 0) return null;
      parts[pick] -= 1;
      have -= 1;
    }
    return parts.map((part) => part * grid);
  }

  function stepsOf(id: string): Step[] | null {
    const minutes = minutesOf(id);
    if (minutes === null || minutes < MIN_STUDY || minutes > MAX_STUDY) return null;
    const weights = weightsOf(id);
    const parts = split(weights.map((step) => step.weight), minutes);
    return parts ? weights.map((step, index) => ({ title: step.title, minutes: parts[index] })) : null;
  }

  function studyProblem(id: string): string {
    const study = studies[id];
    if (!study || (!study.custom && study.minutes === null)) return '공부 시간을 골라 주세요.';
    const minutes = minutesOf(id);
    if (minutes === null || minutes < MIN_STUDY || minutes > MAX_STUDY) return '공부 시간은 30분에서 100시간까지 정해 주세요.';
    if (!stepsOf(id)) return '공부 시간이 짧아 단계마다 5분씩 나눌 수 없습니다. 공부 시간을 늘리거나 단계가 적은 틀을 골라 주세요.';
    return '';
  }

  function choose(id: string, minutes: number) {
    studies[id] = { ...studies[id], minutes, custom: false };
    delete studyErrors[id];
  }

  // 직접 정하기 starts from the time picked, if any.
  function customize(id: string) {
    const study = studies[id];
    const minutes = study.custom ? null : study.minutes;
    studies[id] = { ...study, custom: true, hours: minutes === null ? study.hours : Math.floor(minutes / 60), extra: minutes === null ? study.extra : String(minutes % 60) };
    delete studyErrors[id];
    void tick().then(() => document.getElementById('exam-hours-' + id)?.focus());
  }

  async function toStart(event: SubmitEvent) {
    event.preventDefault();
    if (busy) return;
    const wrong = picks.find((exam) => problems[exam.id]);
    if (wrong || tooMany) {
      attempted = true;
      if (wrong) document.getElementById('exam-study-' + wrong.id)?.querySelector<HTMLElement>('button, input, select')?.focus();
      return;
    }
    error = '';
    feedback = '';
    // The day defaults again once the exams changed: 14 days before the first, or today when that has passed.
    if (!startDate || startFor !== chosen.join()) {
      const lead = addDays(zonedParts(firstStart, zone).date, -LEAD_DAYS);
      startDate = lead < today ? today : lead;
      startFor = chosen.join();
    }
    startError = '';
    stage = 'start';
    await focusHeading();
  }

  // ---- 시작일 ----

  // "11월 30일 (월)부터 12월 14일 (월) 오전 10:00 시험 전까지": the horizon the plan is made over.
  function spanText(start: number, end: number): string {
    const from = zonedParts(start, zone);
    const begins = from.time === '00:00' ? dayLabel(from.date) : instantLabel(new Date(start).toISOString(), zone, clock.format);
    return begins + '부터 ' + instantLabel(new Date(end).toISOString(), zone, clock.format) + ' 시험 전까지';
  }

  async function prepare(event: SubmitEvent) {
    event.preventDefault();
    if (busy) return;
    if (startProblem) {
      startError = startProblem;
      document.getElementById('exam-start-date')?.focus();
      return;
    }
    const input: PlannerExamReviewInput[] = picks.map((exam) => ({ exam_id: exam.id, study_minutes: minutesOf(exam.id)!, template_id: studies[exam.id].template || null }));
    busy = true;
    error = '';
    startError = '';
    try {
      const answer = await invoke<PlannerExamReviews>('planner_prepare_exam_reviews', { request: { exams: input, start_date: startDate } });
      onprepared();
      made = answer.reviews.flatMap((review) => review.tasks);
      madeExams = answer.reviews.length;
      goals = [...answer.reviews.map((review) => review.goal), ...goals];
      goal = null;
      planRequest = answer.plan;
      chosen = [];
      busy = false;
      await schedule();
    } catch (reason) {
      busy = false;
      await refused(reason, input);
    }
  }

  // A refused preparation: an exam prepared or gone meanwhile reads the list again; a study or day the backend
  // refused goes back to where it is set.
  async function refused(reason: unknown, input: PlannerExamReviewInput[]) {
    const code = plannerErrorCode(reason);
    const message = plannerError(reason);
    const issue = plannerIssues(reason)[0];
    const index = Number(/^\/exams\/(\d+)\/(\w+)$/.exec(issue?.path ?? '')?.[1] ?? NaN);
    const field = /^\/exams\/\d+\/(\w+)$/.exec(issue?.path ?? '')?.[1];
    if (code === 'illegal_transition' || code === 'not_found' || field === 'exam_id') {
      await load();
      stage = 'exams';
      error = message;
      await focusHeading();
    } else if (field === 'study_minutes' || field === 'template_id') {
      const id = input[index]?.exam_id;
      if (id) studyErrors[id] = issue.message;
      if (field === 'template_id') await load();
      stage = 'study';
      error = message;
      await focusHeading();
    } else if (issue?.path === '/start_date') {
      startError = issue.message;
      await tick();
      document.getElementById('exam-start-date')?.focus();
    } else error = message;
  }

  // ---- 일정안 (as 계획 세우기's, PlanFlow) ----

  // A prepared exam with nothing planned: its goal's open tasks, from now to the exam.
  async function scheduleGoal(exam: PlannerCommitment) {
    if (busy) return;
    const owner = preparedBy.get(exam.id);
    if (!owner) return;
    const tasks = standing(exam).tasks;
    made = tasks;
    madeExams = 0;
    goal = { id: owner.id, title: owner.title };
    planRequest = { scope: { goal_id: owner.id }, horizon: planHorizon(tasks.map((task) => task.due_at), Date.now()) };
    error = '';
    feedback = '';
    await schedule();
  }

  // The hours are read again (the tasks exist now); with any, candidates are made.
  async function schedule() {
    plan = null;
    picked = null;
    violations = [];
    try {
      hours = await invoke<PlannerAvailability>('planner_get_availability');
      zone = hours.time_zone;
    } catch { /* Making the plan reports a failure of its own. */ }
    stage = 'schedule';
    await focusHeading();
    if (!noHours) await send(makePlan);
  }

  async function makePlan() {
    showPlan(await invoke<PlannerPlan>('planner_create_plan', { plan: planRequest }));
  }

  // A plan made again keeps the picked way when it is still there, otherwise the first candidate that can be approved.
  function showPlan(next: PlannerPlan) {
    const policy = choice?.policy;
    plan = next;
    picked = next.candidates.find((candidate) => candidate.policy === policy)?.id
      ?? next.candidates.find((candidate) => candidate.feasible)?.id ?? next.candidates[0]?.id ?? null;
  }

  async function remake() {
    showPlan(await invoke<PlannerPlan>('planner_regenerate_plan', { id: plan!.id, expectedVersion: plan!.version }));
  }

  // One command at a time; a failure is read by planFailed.
  async function send(action: () => Promise<void>) {
    if (busy) return;
    busy = true;
    error = '';
    feedback = '';
    violations = [];
    try {
      await action();
    } catch (reason) {
      await planFailed(reason);
    } finally {
      busy = false;
    }
  }

  // Hours or appointments changed since the candidates were made: they are made again. The plan changed elsewhere:
  // it is read again, or made anew once it is gone. A broken rule is named.
  async function planFailed(reason: unknown) {
    let failure = reason;
    const code = plannerErrorCode(reason);
    if (plan && (code === 'availability_changed' || code === 'version_conflict' || code === 'not_found')) {
      try {
        if (code === 'availability_changed') await remake();
        else showPlan(await invoke<PlannerPlan>('planner_get_plan', { id: plan.id }));
        error = code === 'availability_changed' ? HOURS_CHANGED : PLAN_CHANGED;
        return;
      } catch (again) {
        failure = again;
        if (plannerErrorCode(again) === 'not_found') { plan = null; picked = null; }
      }
    }
    error = plannerError(failure);
    if (plannerErrorCode(failure) === 'constraint_violation') violations = (failure as PlannerError).violations ?? [];
  }

  async function regenerate() {
    await send(async () => {
      await remake();
      feedback = '지금 가용 시간과 약속으로 일정안을 다시 만들었습니다.';
    });
  }

  // Approving a candidate writes its blocks, guarded by the hours' version the candidates were made for.
  async function approve(event: SubmitEvent) {
    event.preventDefault();
    const current = plan;
    const candidate = choice;
    if (!current || !candidate?.feasible) return;
    await send(async () => {
      scheduled = await invoke<PlannerPlanVersion>('planner_approve_candidate', { planId: current.id, candidateId: candidate.id, availabilityVersion: current.availability_version });
      stage = 'done';
      onscheduled();
      await focusHeading();
    });
  }

  async function back(to: Stage) {
    if (busy) return;
    error = '';
    feedback = '';
    stage = to;
    await focusHeading();
  }

  // Nothing is asked: before 할 일 만들기 nothing was stored, after it the tasks stay (the 일정안 says so).
  function close() {
    if (busy || closing) return;
    closing = true;
    dialog.close();
    if (opener?.isConnected) opener.focus();
    onclose();
  }

  // Closes the dialog for another screen.
  function leave(open: () => void) {
    closing = true;
    dialog.close();
    open();
  }
</script>

<!-- Escape closes it (not while a command is out); stopping it here keeps it from reaching the page behind. -->
<dialog bind:this={dialog} class="exam-flow sheet" aria-labelledby="exam-flow-title" aria-busy={busy || loading}
  oncancel={(event) => { event.preventDefault(); close(); }}
  onclose={() => { if (!closing && !disposed) { closing = true; onclose(); } }}
  onkeydown={(event) => { if (event.key === 'Escape') event.stopPropagation(); }}>
  <header class="exam-head sheet-head">
    <h2 id="exam-flow-title">시험 준비</h2>
    <SheetClose disabled={busy} onclick={close} />
    {#if !goal}
      <ol class="setup-steps setup-progress exam-progress" aria-label="시험 준비 단계">
        {#each progress as [id, label], index (id)}
          {@const done = stage === 'done' || index < current}
          <li class:done class:current={index === current} aria-current={index === current ? 'step' : undefined}><span aria-hidden="true">{#if done}<Icon name="check" size={12} />{:else}{index + 1}{/if}</span>{label}</li>
        {/each}
      </ol>
    {/if}
  </header>

  {#snippet messages()}
    {#if error}<p class="archive-error" role="alert">{error}</p>{/if}
    <p class="archive-feedback" role="status" aria-live="polite">{feedback}</p>
  {/snippet}

  <!-- Hours are set in 설정 › 계획; leaving for it keeps every task made so far. -->
  {#snippet hoursNote(text: string, title = '가용 시간을 먼저 정해 주세요')}
    <section class="exam-notes exam-hours" aria-labelledby="exam-hours-title">
      <h4 id="exam-hours-title">{title}</h4>
      <p>{text}</p>
      <button type="button" class="text-button" onclick={() => leave(onsettings)}>설정 › 계획 열기</button>
    </section>
  {/snippet}

  {#snippet madeList()}
    <ol class="exam-made" aria-label={goal ? '남은 할 일' : '만든 할 일'}>
      {#each made as task (task.id)}<li>{task.title}{#if task.estimate}<span class="exam-made-time">{' · '}{durationLabel(task.estimate.p50_minutes)}</span>{/if}</li>{/each}
    </ol>
  {/snippet}

  {#key stage}
  <div class="exam-stage" in:fade>
    {#if stage === 'exams'}
      <form class="exam-form" novalidate onsubmit={toStudy}>
        <div class="exam-body sheet-body">
          <h3 class="exam-title" bind:this={heading} tabindex="-1">준비할 시험을 골라 주세요</h3>
          <p class="exam-lede">고른 시험마다 개념 정리, 문제 풀이, 최종 복습 할 일을 만들고 시험 전까지 일정안을 짭니다. 할 일 만들기를 누르기 전에는 아무것도 저장하지 않습니다.</p>
          {@render messages()}
          {#if loading && !exams.length}
            <p class="loading" role="status">시험을 불러오는 중입니다…</p>
          {:else if loadFailed}
            <p class="muted">시험 목록을 불러오지 못했습니다. <button type="button" class="text-button" onclick={() => void load()}>다시 시도</button></p>
          {:else}
            {#if noHours}{@render hoursNote('할 일은 만들 수 있지만, 주간 가용 시간이 없으면 일정안은 만들지 못합니다.')}{/if}
            {#if offered.length}
              <fieldset class="exam-picks">
                <legend class="field-label">{request.term.title} 시험</legend>
                {#each offered as exam (exam.id)}
                  <label class="exam-pick">
                    <input type="checkbox" checked={chosen.includes(exam.id)} disabled={busy || (!chosen.includes(exam.id) && chosen.length >= MAX_EXAMS)} onchange={() => toggle(exam.id)} />
                    <span class="exam-pick-name">{exam.title}</span>{' '}
                    <span class="exam-pick-when">{examTime(exam)}{#if exam.location}{' · '}{exam.location}{/if}</span>
                  </label>
                {/each}
              </fieldset>
              {#if chosen.length >= MAX_EXAMS}<p class="footnote">한 번에 12개까지 고를 수 있습니다.</p>{/if}
            {:else}
              <p class="muted exam-empty">{prepared.length ? '이 학기의 남은 시험은 모두 준비했습니다.' : '이 학기에 준비할 시험이 없습니다. 설정 › 학기의 시험과 보강에서 시험을 넣어 주세요.'}</p>
            {/if}
            {#if prepared.length}
              <section class="exam-notes exam-prepared" aria-labelledby="exam-prepared-title">
                <h4 id="exam-prepared-title">이미 준비한 시험</h4>
                <ul class="exam-prepared-list">
                  {#each prepared as exam (exam.id)}
                    {@const status = standing(exam)}
                    <li>
                      <span class="exam-pick-name">{exam.title}</span>{' '}
                      <span class="exam-pick-when">{examTime(exam)}</span>{' '}
                      <span class="exam-standing">{status.line}</span>
                      {#if status.schedulable}<button type="button" class="text-button" aria-label={exam.title + ' 일정 잡기'} disabled={busy} onclick={() => void scheduleGoal(exam)}>일정 잡기</button>{/if}
                    </li>
                  {/each}
                </ul>
                <p class="footnote">같은 시험은 한 번만 준비합니다. 공부 시간을 바꾸려면 할 일 페이지에서 할 일의 예상 시간을 고쳐 주세요.</p>
              </section>
            {/if}
            {#if started}<p class="footnote">이미 시작한 시험 {started}개는 준비할 수 없어 뺐습니다.</p>{/if}
          {/if}
        </div>
        <div class="exam-foot sheet-foot">
          <button type="button" class="button secondary small sheet-dismiss" disabled={busy} onclick={close}>닫기</button>
          <button class="button small" disabled={busy || loading || !picks.length}>{picks.length ? '다음 · 시험 ' + picks.length + '개' : '다음'}</button>
        </div>
      </form>
    {:else if stage === 'study'}
      <form class="exam-form" novalidate onsubmit={toStart}>
        <div class="exam-body sheet-body">
          <h3 class="exam-title" bind:this={heading} tabindex="-1">공부 시간을 정해 주세요</h3>
          <p class="exam-lede">시험마다 공부할 시간과 단계를 골라 주세요. 공부 시간을 단계마다 나눈 것이 할 일의 예상 시간이 됩니다.</p>
          {@render messages()}
          {#each picks as exam (exam.id)}
            {@const study = studies[exam.id]}
            {@const steps = shares[exam.id]}
            {@const problem = studyErrors[exam.id] || problems[exam.id]}
            <fieldset class="exam-study" id={'exam-study-' + exam.id}>
              <legend>{exam.title} · {examDay(exam)}</legend>
              <div class="exam-chips" role="group" aria-label={exam.title + ' 공부 시간'}>
                {#each CHOICES as minutes (minutes)}
                  <button type="button" class="exam-chip" class:selected={!study.custom && study.minutes === minutes} aria-pressed={!study.custom && study.minutes === minutes} disabled={busy} onclick={() => choose(exam.id, minutes)}>{durationLabel(minutes)}</button>
                {/each}
                <button type="button" class="exam-chip" class:selected={study.custom} aria-pressed={study.custom} disabled={busy} onclick={() => customize(exam.id)}>직접 정하기</button>
              </div>
              {#if study.custom}
                <div class="exam-custom" role="group" aria-label={exam.title + ' 직접 정한 공부 시간'}>
                  <label class="exam-field"><input id={'exam-hours-' + exam.id} type="number" inputmode="numeric" min="0" max="100" step="1" bind:value={studies[exam.id].hours} disabled={busy} aria-label="시간" oninput={() => delete studyErrors[exam.id]} /><span aria-hidden="true">시간</span></label>
                  <label class="exam-field"><select bind:value={studies[exam.id].extra} disabled={busy} aria-label="분" onchange={() => delete studyErrors[exam.id]}>{#each Array.from({ length: 12 }, (_, index) => String(index * 5)) as value (value)}<option {value}>{value}</option>{/each}</select><span aria-hidden="true">분</span></label>
                </div>
              {/if}
              <!-- label for, not a wrapping label: the chosen option would join the select's name. -->
              <div class="exam-field exam-template"><label class="field-label" for={'exam-template-' + exam.id}>단계</label>
                <select id={'exam-template-' + exam.id} bind:value={studies[exam.id].template} disabled={busy} onchange={() => delete studyErrors[exam.id]}>
                  <option value="">기본 · 개념 정리 → 문제 풀이 → 최종 복습</option>
                  {#each usable as template (template.id)}<option value={template.id}>틀 · {template.name} ({template.steps.length}단계)</option>{/each}
                </select>
              </div>
              {#if steps}
                <ol class="exam-split" aria-label={exam.title + ' 단계별 시간'}>
                  {#each steps as step, index (index)}<li><span>{step.title}</span><span class="exam-split-time">{durationLabel(step.minutes)}</span></li>{/each}
                </ol>
              {/if}
              {#if problem && (attempted || studyErrors[exam.id] || study.custom || study.minutes !== null)}<p class="archive-error exam-problem">{problem}</p>{/if}
            </fieldset>
          {/each}
          {#if tooMany}<p class="archive-error" role="alert">한 번에 준비할 할 일이 100개를 넘습니다. 시험을 나눠서 준비하거나 단계가 적은 틀을 골라 주세요.</p>{/if}
        </div>
        <div class="exam-foot sheet-foot">
          <button type="button" class="button secondary small" disabled={busy} onclick={() => void back('exams')}>이전</button>
          <span class="exam-foot-end">
            <span class="footnote exam-total">{total ? '모두 ' + durationLabel(total) : ''}</span>
            <button class="button small" disabled={busy}>다음</button>
          </span>
        </div>
      </form>
    {:else if stage === 'start'}
      <form class="exam-form" novalidate onsubmit={prepare}>
        <div class="exam-body sheet-body">
          <h3 class="exam-title" bind:this={heading} tabindex="-1">언제부터 공부할까요?</h3>
          <p class="exam-lede">이 날부터 마지막 시험 전까지 일정안을 짭니다. 처음에는 첫 시험 14일 전(지났으면 오늘)을 골라 둡니다.</p>
          {@render messages()}
          <div class="exam-start">
            <label class="exam-field"><span class="field-label">공부 시작일</span><input id="exam-start-date" type="date" bind:value={startDate} min={today} max={latestStart} disabled={busy} oninput={() => startError = ''} /></label>
            {#if !startProblem}<p class="footnote exam-span">{spanText(studyStart, Math.floor(lastStart / MINUTE) * MINUTE)}</p>{/if}
          </div>
          {#if startError || (startProblem && startDate)}<p class="archive-error" role="alert">{startError || startProblem}</p>{/if}
          {#if noHours}{@render hoursNote('할 일은 만들지만, 주간 가용 시간이 없으면 일정안은 만들지 못합니다.')}{/if}
          <section class="exam-notes" aria-labelledby="exam-plan-title">
            <h4 id="exam-plan-title">만들 할 일 {taskCount}개 · 모두 {durationLabel(total)}</h4>
            <ul class="exam-plan-list">
              {#each picks as exam (exam.id)}
                <li>
                  <span class="exam-plan-goal">{exam.title} 시험 준비</span>{' '}
                  <span class="exam-pick-when">마감 {examTime(exam)}</span>
                  <ol class="exam-split">
                    {#each shares[exam.id] ?? [] as step, index (index)}<li><span>{exam.title} {step.title}</span><span class="exam-split-time">{durationLabel(step.minutes)}</span></li>{/each}
                  </ol>
                </li>
              {/each}
            </ul>
            <p class="footnote">단계는 앞 단계를 끝낸 뒤에 하도록 순서를 두고, 모두 시험 시작까지 마감입니다.</p>
          </section>
        </div>
        <div class="exam-foot sheet-foot">
          <button type="button" class="button secondary small" disabled={busy} onclick={() => void back('study')}>이전</button>
          <button class="button small" disabled={busy}>{busy ? '만드는 중…' : '할 일 만들기'}</button>
        </div>
      </form>
    {:else if stage === 'schedule' && noHours}
      <div class="exam-form">
        <div class="exam-body sheet-body">
          <h3 class="exam-title" bind:this={heading} tabindex="-1">{goal ? '일정을 잡지 못했습니다' : '할 일 ' + made.length + '개를 만들었습니다'}</h3>
          <p class="exam-lede">{goal ? '‘' + goal.title + '’의 할 일 ' + made.length + '개는 그대로 있습니다.' : '할 일 페이지의 시험 준비 묶음에서 단계 순서대로 볼 수 있습니다.'}</p>
          {@render madeList()}
          {@render hoursNote('주간 가용 시간이 없어 일정안을 만들지 못했습니다. ' + (goal ? '할 일은 그대로 남습니다.' : '만든 할 일은 그대로 남습니다.'))}
        </div>
        <div class="exam-foot sheet-foot">
          <button type="button" class="button secondary small sheet-dismiss" onclick={close}>닫기</button>
          <button type="button" class="button small" onclick={() => leave(ontodos)}>할 일에서 보기</button>
        </div>
      </div>
    {:else if stage === 'schedule'}
      <form class="exam-form" novalidate onsubmit={approve}>
        <div class="exam-body sheet-body">
          <h3 class="exam-title" bind:this={heading} tabindex="-1">일정안을 골라 주세요</h3>
          <p class="exam-lede">{goal ? '‘' + goal.title + '’의 남은 할 일 ' + made.length + '개로 일정안을 만듭니다.' : '시험 ' + madeExams + '개의 할 일 ' + made.length + '개를 만들었습니다.'}{#if planRequest}{' '}{spanText(Date.parse(planRequest.horizon.start), Date.parse(planRequest.horizon.end))} 블록을 잡습니다.{/if} 일정안 하나를 확정하면 그 시간에 블록을 잡습니다. 지금 닫으면 할 일만 남습니다.</p>
          {@render messages()}
          {#if violations.length}
            <ul class="exam-violations" aria-label="맞지 않는 규칙">
              {#each violations as violation, index (index)}<li>{violationText(violation, { zone: plan?.time_zone ?? zone, format: clock.format, title: (id) => titles[id] })}</li>{/each}
            </ul>
          {/if}
          {#if plan}
            {#if shortage > 0}
              {@render hoursNote('어느 일정안에도 모든 할 일을 넣을 수 없습니다. 설정 › 계획에서 가용 시간을 늘리거나 공부 시작일을 앞당겨 주세요. 할 일은 그대로 남습니다.', '가용 시간이 ' + spanLabel(shortage) + ' 모자랍니다')}
            {/if}
            <PlanCandidates {plan} {picked} {titles} due disabled={busy} onpick={(id) => picked = id} />
            {#if choice && !choice.feasible && !shortage}
              <p class="exam-blocked">{approvable ? '이 일정안은 그대로 확정할 수 없습니다. 확정할 수 있는 다른 일정안을 골라 주세요.' : '어느 일정안도 그대로 확정할 수 없습니다. 할 일은 그대로 남습니다.'}</p>
            {/if}
            <button type="button" class="text-button exam-remake" disabled={busy} onclick={() => void regenerate()}><Icon name="refresh" size={14} />일정안 다시 만들기</button>
          {:else if busy}
            <p class="loading" role="status">일정안을 만드는 중입니다…</p>
          {/if}
        </div>
        <div class="exam-foot sheet-foot">
          <button type="button" class="button secondary small sheet-dismiss" disabled={busy} onclick={close}>닫기</button>
          {#if plan}
            <button class="button small" disabled={busy || !choice?.feasible}>{busy ? '확정하는 중…' : '이 일정으로 확정'}</button>
          {:else}
            <button type="button" class="button small" disabled={busy} onclick={() => void send(makePlan)}>{busy ? '만드는 중…' : '다시 시도'}</button>
          {/if}
        </div>
      </form>
    {:else if stage === 'done'}
      <div class="exam-form">
        <div class="exam-body sheet-body">
          <h3 class="exam-title" bind:this={heading} tabindex="-1">일정을 확정했습니다</h3>
          <p class="exam-lede">‘{choice ? policies[choice.policy]?.label ?? '' : ''}’ 일정안으로 블록 {scheduled?.blocks.length ?? 0}개를 잡았습니다.{#if first}{' '}첫 블록은 {instantLabel(first.start_at, plan?.time_zone ?? zone, clock.format)}에 시작합니다.{/if}</p>
          {@render madeList()}
        </div>
        <div class="exam-foot sheet-foot">
          <button type="button" class="button secondary small sheet-dismiss" onclick={close}>닫기</button>
          <span class="exam-foot-end">
            <button type="button" class="button secondary small" onclick={() => leave(ontodos)}>할 일에서 보기</button>
            <button type="button" class="button small" onclick={() => leave(ontoday)}>오늘에서 보기</button>
          </span>
        </div>
      </div>
    {/if}
  </div>
  {/key}
</dialog>

<style>
  .exam-flow { width: min(640px, calc(100vw - 32px)); max-width: none; max-height: calc(100vh - 48px); margin: auto; padding: 0; border: 1px solid var(--line-strong); border-radius: 10px; background: var(--surface); color: var(--text); box-shadow: 0 10px 32px rgb(0 0 0 / .14), 0 1px 3px rgb(0 0 0 / .08); }
  :global(:root[data-theme=dark]) .exam-flow { box-shadow: 0 10px 32px rgb(0 0 0 / .45), 0 1px 3px rgb(0 0 0 / .3); }
  .exam-flow[open] { display: flex; flex-direction: column; }
  .exam-flow::backdrop { background: rgb(0 0 0 / .28); }
  .exam-head { display: grid; gap: 12px; padding: 18px 22px 14px; border-bottom: 1px solid var(--line); }
  .exam-head h2 { font-size: 17px; font-weight: 700; }
  .exam-progress { margin: 0; }
  /* An auto basis: with a 0% one WebKitGTK sizes the auto-height dialog from it and collapses the stage (Z1). */
  .exam-stage, .exam-form { display: flex; flex-direction: column; min-height: 0; flex: 1 1 auto; }
  .exam-body { display: grid; gap: 12px; align-content: start; min-height: 0; overflow-y: auto; padding: 16px 22px; }
  .exam-title { font-size: 15px; font-weight: 650; }
  .exam-title:focus { outline: none; }
  .exam-lede { margin-top: -8px; font-size: 12.5px; color: var(--secondary); line-height: 1.6; word-break: keep-all; }
  .exam-body .archive-feedback:empty { display: none; }
  .exam-foot { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 8px; padding: 12px 22px; border-top: 1px solid var(--line); }
  .exam-foot-end { display: flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: 8px; margin-left: auto; }
  .exam-empty { word-break: keep-all; }
  .exam-picks { display: grid; gap: 2px; min-width: 0; margin: 0; padding: 0; border: 0; }
  .exam-picks legend { margin-bottom: 4px; padding: 0; color: var(--secondary); }
  .exam-pick { display: flex; flex-wrap: wrap; align-items: baseline; gap: 2px 8px; padding: 7px 10px; border: 1px solid var(--line); border-radius: 8px; font-size: 13px; cursor: pointer; }
  .exam-pick:has(input:checked) { border-color: var(--accent); background: var(--soft); }
  .exam-pick:has(input:disabled) { cursor: default; }
  .exam-pick input { margin: 0; accent-color: var(--accent-fill); align-self: center; }
  .exam-pick-name, .exam-plan-goal { font-weight: 600; color: var(--text); overflow-wrap: anywhere; }
  .exam-pick-when { font-size: 12px; color: var(--secondary); font-variant-numeric: tabular-nums; }
  .exam-notes { display: grid; gap: 6px; justify-items: start; padding: 10px 12px; border: 1px solid var(--line); border-radius: 8px; background: var(--pane); font-size: 12.5px; color: var(--text-2); }
  .exam-notes h4 { margin: 0; font-size: 12.5px; font-weight: 650; color: var(--text); }
  .exam-notes p { line-height: 1.55; word-break: keep-all; }
  .exam-prepared-list, .exam-plan-list { display: grid; gap: 6px; width: 100%; padding: 0; list-style: none; }
  .exam-prepared-list li { display: flex; flex-wrap: wrap; align-items: baseline; gap: 2px 8px; }
  .exam-standing { color: var(--text-2); }
  .exam-study { display: grid; gap: 8px; min-width: 0; margin: 0; padding: 10px 12px 12px; border: 1px solid var(--line); border-radius: 8px; }
  .exam-study legend { padding: 0 4px; font-size: 13px; font-weight: 600; color: var(--text); }
  .exam-chips { display: flex; flex-wrap: wrap; gap: 6px; }
  .exam-chip { min-height: 26px; padding: 2px 11px; border: 1px solid var(--line-strong); border-radius: 13px; background: var(--surface); font-size: 12px; color: var(--text); }
  .exam-chip.selected { border-color: var(--accent); background: var(--soft); color: var(--accent); font-weight: 600; }
  .exam-chip:hover:not(:disabled) { border-color: var(--accent); color: var(--accent); }
  .exam-custom { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 12px; }
  .exam-field { display: inline-flex; align-items: center; gap: 6px; min-width: 0; font-size: 12.5px; color: var(--secondary); }
  .exam-field input, .exam-field select { min-width: 0; font: inherit; font-size: 13px; color: var(--text); background: var(--field); border: 1px solid var(--line-strong); border-radius: 6px; padding: 3px 8px; }
  .exam-custom input { width: 72px; font-variant-numeric: tabular-nums; }
  .exam-template { flex-wrap: wrap; }
  .exam-template .field-label { margin: 0; color: var(--secondary); }
  .exam-template select { max-width: 100%; }
  .exam-split { display: flex; flex-wrap: wrap; gap: 2px 14px; padding: 0; list-style: none; font-size: 12.5px; color: var(--text-2); }
  .exam-split li { display: inline-flex; gap: 6px; }
  .exam-split li + li::before { content: '→'; color: var(--muted); }
  .exam-split-time { font-variant-numeric: tabular-nums; color: var(--text); }
  .exam-plan-list .exam-split { margin-top: 2px; }
  .exam-problem { margin: 0; }
  .exam-total { margin: 0; font-variant-numeric: tabular-nums; }
  .exam-start { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 14px; }
  .exam-span { margin: 0; }
  .exam-made { display: grid; gap: 4px; padding-left: 20px; list-style: decimal; font-size: 13px; }
  .exam-made-time { color: var(--secondary); font-variant-numeric: tabular-nums; }
  .exam-violations { display: grid; gap: 2px; margin-top: -6px; padding-left: 16px; list-style: disc; font-size: 12.5px; color: var(--danger); line-height: 1.55; }
  .exam-blocked { font-size: 12.5px; color: var(--danger); line-height: 1.55; word-break: keep-all; }
  .exam-remake { justify-self: start; display: inline-flex; align-items: center; gap: 4px; }
  @media (max-width: 640px) {
    .exam-head, .exam-body, .exam-foot { padding-left: 16px; padding-right: 16px; }
  }
  /* The phone's sheet (app.css): text two steps up, and chips and rows a thumb can hit. */
  :global(:root[data-form=phone]) .exam-title { font-size: 17px; }
  :global(:root[data-form=phone]) .exam-lede,
  :global(:root[data-form=phone]) .exam-notes,
  :global(:root[data-form=phone]) .exam-notes h4,
  :global(:root[data-form=phone]) .exam-field,
  :global(:root[data-form=phone]) .exam-split,
  :global(:root[data-form=phone]) .exam-chip,
  :global(:root[data-form=phone]) .exam-violations,
  :global(:root[data-form=phone]) .exam-blocked { font-size: 14px; }
  :global(:root[data-form=phone]) .exam-pick,
  :global(:root[data-form=phone]) .exam-study legend,
  :global(:root[data-form=phone]) .exam-made { font-size: 15px; }
  :global(:root[data-form=phone]) .exam-pick-when { font-size: 13.5px; }
  :global(:root[data-form=phone]) .exam-pick { min-height: 52px; align-items: center; gap: 2px 10px; padding: 8px 12px; }
  :global(:root[data-form=phone]) .exam-chips { gap: 8px; }
  :global(:root[data-form=phone]) .exam-chip { min-height: 44px; padding: 4px 16px; border-radius: 22px; }
</style>
