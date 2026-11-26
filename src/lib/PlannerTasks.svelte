<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { CalendarTodo, PlannerAvailability, PlannerBlock, PlannerBlockPage, PlannerBlockQuery, PlannerGoal, PlannerGoalPage, PlannerProject, PlannerProjectPage, PlannerReminderMinutes, PlannerSession, PlannerTask, PlannerTaskCreate, PlannerTaskDraft, PlannerTaskPage, PlannerTaskPatch, PlannerWorkSession, TodoPrefill } from './types';
  import { archiveError, deadlineLabel } from './archive-format';
  import { clock } from './clock.svelte';
  import { confirmAction } from './confirm';
  import { addDays, DEFAULT_PRIORITY, DEFAULT_SESSION, durationLabel, estimateInput, folderName, instantLabel, isStale, plannerError, plannerErrorCode, priorities, reminderChoices, reminderLabel, systemZone, taskDue, zonedInstant, zonedParts, type PlanRequest } from './planner';
  import DocumentReader from './DocumentReader.svelte';
  import EstimationProfile from './EstimationProfile.svelte';
  import Icon from './Icon.svelte';
  import PlannerCapture from './PlannerCapture.svelte';
  import PlannerFolders from './PlannerFolders.svelte';
  import TemplateSave from './TemplateSave.svelte';
  import TimeField from './TimeField.svelte';
  import { fade, slide } from './motion';
  import { isAndroid } from './platform';

  // 할 일, added by the `planner` extension: the planner's tasks (calendar
  // todos are tasks too, DECISIONS D4). Open tasks are grouped by due in the
  // owner's zone, finished ones wait behind a disclosure. Each write carries the
  // version last read; a stale one reads the list again and says so.
  // `sections` is the page's list of groups: each goal a 계획 세우기 made comes
  // first with its open tasks in step order, then the due groups hold the rest.
  // A goal's heading names its next block, or offers 일정 잡기 (PlanFlow at
  // 일정안 for the goal) while none of its tasks has a block ahead.
  // The form's 자세히 holds what planning reads: the priority, the tasks to
  // finish first (none that already waits for this one) and whether the task
  // may be split, with the length of one sitting.
  // The folder chips above (PlannerFolders) narrow the page to one folder's
  // tasks, open and finished; the form's 폴더 moves a task, and a new one goes
  // into the chosen folder. Dependencies and 일정 잡기 still see every task.
  // 자세히 also holds the task's 예상 시간 (DECISIONS D28): the base estimate,
  // which learning corrects, set apart from the task's own fields. A row's
  // 계획하기 plans that one task (PlanFlow at 일정안); without an estimate it
  // opens the form at 예상 시간 first, and saving it opens the plan. Neither is
  // offered while the task, or an open task it waits for, has a block ahead.
  // The toolbar's 내 패턴 shows EstimationProfile in place of the list.
  // A goal's heading also offers 틀로 저장 (TemplateSave, DECISIONS D30).
  // While the AI 도우미 is on, the toolbar's 말로 적기 opens PlannerCapture above
  // the list: a note read into task drafts, the picked ones added to the folder
  // a new task would go to; a draft's 고치기 opens the add form filled with it.
  let { desktop, enabledSources, ai, onsettings, onchange, ontasks, oncalendar, planned = 0, onplan, onfocus, onnotes, capture = false, onassistant }: {
    desktop: boolean;
    // For the notice a notice-made task opens: sources whose extension is on.
    enabledSources: string[];
    ai: boolean;
    // Opens 설정 › 계획.
    onsettings: () => void;
    // After each write, so the sidebar count follows.
    onchange: () => void;
    // Set while Cybercampus is on: opens 과제·마감.
    ontasks?: () => void;
    // Set while the calendar is on: the reader's 할 일로 추가.
    oncalendar?: (prefill: TodoPrefill) => void;
    // Counts approved 계획 세우기 runs: each one reads the page again.
    planned?: number;
    // Set while the planner is on: opens 계획 세우기.
    onplan?: (request: PlanRequest) => void;
    // Set while the planner is on: a focus started on a task (no block), for the focus view to open.
    onfocus?: (session: PlannerWorkSession) => void;
    // Set while the planner is on: opens 노트 with the task's notes.
    onnotes?: (task: PlannerTask) => void;
    // The AI 도우미 is on: 말로 적기 is offered.
    capture?: boolean;
    // Opens 설정 › AI 도우미.
    onassistant?: () => void;
  } = $props();

  type Draft = {
    title: string; description: string; date: string; time: string | null; reminder: PlannerReminderMinutes | null;
    priority: number; depends_on: string[]; splittable: boolean; session: PlannerSession | null;
    // The folder's id; '' while the folders could not be read (a new task then goes to the Inbox).
    project_id: string;
    // 예상 시간 as typed, in minutes: 보통 (P50) and 넉넉히 (P90, empty for the usual spread); the base estimate's at first.
    p50: string; p90: string;
  };
  type Group = 'overdue' | 'today' | 'tomorrow' | 'week' | 'later' | 'undated';
  const groups: [Group, string][] = [['overdue', '지난 마감'], ['today', '오늘'], ['tomorrow', '내일'], ['week', '7일 안'], ['later', '이후'], ['undated', '마감 없음']];
  const historyStep = 20;
  const STALE = '그사이 다른 곳에서 할 일이 바뀌어 최신 내용을 다시 불러왔습니다. 확인한 뒤 다시 시도해 주세요.';
  const MISSING = '이 할 일은 그사이 다른 곳에서 삭제되었습니다.';
  const STALE_FORM = '그사이 다른 곳에서 이 할 일이 바뀌어 최신 내용을 다시 불러왔습니다. 고친 내용을 확인한 뒤 다시 저장해 주세요.';
  const FIRST_GONE = '먼저 할 일로 고른 할 일이 그사이 삭제되어 목록에서 뺐습니다. 확인한 뒤 다시 저장해 주세요.';
  // Lengths of one sitting to pick from; a stored length the list lacks joins it.
  const sessionChoices = [10, 15, 20, 25, 30, 45, 60, 90, 120, 150, 180, 240];
  const emptyDraft = (project = ''): Draft => ({ title: '', description: '', date: '', time: null, reminder: null, priority: DEFAULT_PRIORITY, depends_on: [], splittable: false, session: null, project_id: project, p50: '', p90: '' });

  let tasks = $state<PlannerTask[]>([]);
  // Newest first; a goal without open tasks (a 계획 세우기 closed before approval) is not shown.
  let goals = $state<PlannerGoal[]>([]);
  // Every folder, archived ones included, oldest first; null until read, or when the first read failed.
  let folders = $state<PlannerProject[] | null>(null);
  // The chosen folder's id; '' lists every task.
  let folder = $state('');
  let showArchived = $state(false);
  // Planned blocks in force that are not over yet; null until read, or when the read failed.
  let ahead = $state<PlannerBlock[] | null>(null);
  // Finished tasks, latest first; read when the disclosure opens.
  let finished = $state<PlannerTask[] | null>(null);
  let historyOpen = $state(false);
  let historyLoading = $state(false);
  let historyShown = $state(historyStep);
  let zone = $state(systemZone());
  // Whether any weekly hours exist (null until read); a plan needs them.
  let hasHours = $state<boolean | null>(null);
  let loading = $state(true);
  let loadFailed = $state(false);
  let busy = $state(false);
  let error = $state('');
  let feedback = $state('');
  // The task being edited (its id), '' while adding one, null otherwise.
  let editing = $state<string | null>(null);
  let draft = $state<Draft>(emptyDraft());
  // Whether the form's 자세히 is open: closed for a new task, open for one with details of its own.
  let detailsOpen = $state(false);
  // The task picked in 먼저 할 일 before 더하기 adds it.
  let pick = $state('');
  // Finished tasks read for the titles of finished tasks a form's task waits for.
  let doneLookup = $state<PlannerTask[] | null>(null);
  // The edited task as the form first read it: a stale save keeps only the fields changed since.
  let base: Draft | null = null;
  let formError = $state('');
  // The 예상 시간 field a refused estimate is in.
  let estimateField = $state<'p50' | 'p90' | null>(null);
  // The task whose form 계획하기 opened for its missing estimate: saving it opens the plan.
  let planAfter = $state<string | null>(null);
  // 내 패턴, shown in place of the list.
  let patterns = $state(false);
  // 말로 적기, open above the list.
  let capturing = $state(false);
  // The 말로 적기 draft the add form holds: told whether it became a task once the form closes, it then takes the focus.
  let captured: ((added: boolean) => void) | null = null;
  let returnFocus = 'planner-task-add';
  // The notice open in the reader, and the button to focus when it closes.
  let reader = $state<number | null>(null);
  let readerReturn = '';
  let now = $state(Date.now());
  let active = true;
  let loadRequest = 0;

  let today = $derived(zonedParts(now, zone).date);
  let choices = $derived(reminderChoices(Boolean(draft.time), clock.format));

  function groupOf(task: PlannerTask): Group {
    const due = taskDue(task, zone);
    if (!due) return 'undated';
    if (Date.parse(task.due_at!) <= now) return 'overdue';
    if (due.date <= today) return 'today';
    if (due.date === addDays(today, 1)) return 'tomorrow';
    return due.date <= addDays(today, 6) ? 'week' : 'later';
  }
  // A task sits in the first goal that lists it.
  let goalSections = $derived.by(() => {
    const placed = new Set<string>();
    return goals.map((goal) => ({
      id: goal.id, heading: goal.title, goal: true,
      tasks: goal.task_ids.flatMap((id) => {
        const task = tasks.find((item) => item.id === id);
        if (!task || placed.has(id)) return [];
        placed.add(id);
        return [task];
      }),
    })).filter((section) => section.tasks.length);
  });
  // The backend lists open tasks by due day and time, undated last; each group keeps that order.
  // `all` is a section's every open task, whatever the folder: 일정 잡기 plans a goal's tasks together.
  let allSections = $derived.by(() => {
    const inGoals = new Set(goalSections.flatMap((section) => section.tasks.map((task) => task.id)));
    const rest = tasks.filter((task) => !inGoals.has(task.id));
    return [...goalSections, ...groups.map(([id, heading]) => ({ id, heading, goal: false, tasks: rest.filter((task) => groupOf(task) === id) }))
      .filter((section) => section.tasks.length)].map((section) => ({ ...section, all: section.tasks }));
  });
  let sections = $derived(folder
    ? allSections.map((section) => ({ ...section, tasks: section.tasks.filter((task) => task.project_id === folder) })).filter((section) => section.tasks.length)
    : allSections);
  let ordered = $derived(sections.flatMap((section) => section.tasks));
  let finishedShown = $derived(finished && folder ? finished.filter((task) => task.project_id === folder) : finished);
  // Open tasks by folder, for the chips.
  let counts = $derived.by(() => {
    const count: Record<string, number> = {};
    for (const task of tasks) count[task.project_id] = (count[task.project_id] ?? 0) + 1;
    return count;
  });
  let inbox = $derived(folders?.find((item) => item.kind === 'inbox') ?? null);
  // Where 말로 적기 adds tasks: where a new one goes, sent unless it is the Inbox; named when it is not the folder shown.
  let captureFolder = $derived.by(() => {
    const id = defaultFolder();
    return id && id !== inbox?.id ? id : '';
  });
  let captureDestination = $derived.by(() => {
    const id = defaultFolder();
    return folder && id && id !== folder ? `${folderPhrase(id)}에` : '';
  });
  // What the form's 폴더 offers: folders not archived, and the task's own folder whatever it is.
  let folderChoices = $derived.by(() => {
    const own = editing ? tasks.find((task) => task.id === editing)?.project_id : undefined;
    return (folders ?? []).filter((item) => !item.archived || item.id === own || item.id === draft.project_id);
  });
  // Open tasks that wait for the edited one, directly or through others: picking one would close a loop.
  let waiting = $derived.by(() => {
    const found = new Set<string>();
    const queue = editing ? [editing] : [];
    while (queue.length) {
      const id = queue.pop()!;
      for (const task of tasks) {
        if (!found.has(task.id) && task.depends_on.includes(id)) {
          found.add(task.id);
          queue.push(task.id);
        }
      }
    }
    return found;
  });
  // What 먼저 할 일 offers, under the page's own headings: open tasks other than this one not picked yet, in any folder.
  let candidates = $derived(allSections
    .map((section) => ({ id: section.id, heading: section.heading, tasks: section.tasks.filter((task) => task.id !== editing && !draft.depends_on.includes(task.id)) }))
    .filter((section) => section.tasks.length));
  let sessionShown = $derived(draft.session ?? DEFAULT_SESSION);
  let usualMinutes = $derived(/^\d+$/.test(draft.p50.trim()) && Number(draft.p50) > 0 ? Number(draft.p50) : null);
  // The edited task's estimate, when learning has it differ from the base the form shows.
  let learned = $derived.by(() => {
    const estimate = editing ? tasks.find((task) => task.id === editing)?.estimate : null;
    return estimate && (estimate.p50_minutes !== estimate.base.p50_minutes || estimate.p90_minutes !== estimate.base.p90_minutes) ? estimate : null;
  });
  let detailsNote = $derived([
    usualMinutes !== null ? `예상 ${durationLabel(usualMinutes)}` : '',
    draft.priority !== DEFAULT_PRIORITY ? `우선순위 ${priorityWord(draft.priority)}` : '',
    draft.depends_on.length ? `먼저 할 일 ${draft.depends_on.length}개` : '',
    draft.splittable ? '나눠서 함' : '',
  ].filter(Boolean).join(' · ') || '예상 시간, 우선순위, 먼저 할 일, 나눠서 하기');

  // The first block ahead of any task the goal lists, done and deleted ones included: the goal is scheduled.
  function nextBlock(goalId: string): PlannerBlock | null {
    const ids = goals.find((goal) => goal.id === goalId)?.task_ids ?? [];
    return ahead?.find((block) => ids.includes(block.task_id)) ?? null;
  }

  // The first block ahead of the task, or of an open task it waits for (directly or not): planning it again would place that task twice.
  function blockedBy(task: PlannerTask): PlannerBlock | null {
    const seen = new Set<string>();
    const queue = [task.id];
    while (queue.length) {
      const id = queue.pop()!;
      if (seen.has(id)) continue;
      seen.add(id);
      const block = ahead?.find((item) => item.task_id === id);
      if (block) return block;
      queue.push(...tasks.find((item) => item.id === id)?.depends_on ?? []);
    }
    return null;
  }

  // 계획하기 is offered for an open task while the blocks ahead could be read and none is in its way.
  function plannable(task: PlannerTask): boolean {
    return Boolean(onplan) && task.status !== 'done' && ahead !== null && !blockedBy(task);
  }

  function nextLabel(block: PlannerBlock): string {
    return Date.parse(block.start_at) <= now ? '지금 블록 진행 중' : `다음 블록 ${instantLabel(block.start_at, zone, clock.format)}`;
  }

  function priorityWord(priority: number): string {
    return priorities.find(([value]) => value === priority)?.[1] ?? String(priority);
  }

  // A task this one waits for: its title, and whether it is finished (no longer in the open list).
  function firstTask(id: string): { title: string; done: boolean } {
    const open = tasks.find((task) => task.id === id);
    if (open) return { title: open.title, done: false };
    const done = (finished ?? []).find((task) => task.id === id) ?? doneLookup?.find((task) => task.id === id);
    // A live task outside the open list is finished; until the finished ones are read it has no title.
    return { title: done?.title ?? '완료한 할 일', done: true };
  }

  // The open tasks a row's task still waits for, by title.
  function waitsFor(task: PlannerTask): string {
    const open = task.depends_on.flatMap((id) => tasks.find((item) => item.id === id) ?? []);
    if (!open.length) return '';
    return open.length > 1 ? `${open[0].title} 외 ${open.length - 1}개` : open[0].title;
  }

  function dueLabel(task: PlannerTask): string {
    const due = taskDue(task, zone);
    if (!due) return '';
    return deadlineLabel({ document_id: 0, day: due.date, time: due.time, closed: task.status !== 'done' && Date.parse(task.due_at!) <= now }, today, clock.format);
  }

  // The first read, and another after each approved 계획 세우기.
  $effect(() => {
    void planned;
    if (desktop) untrack(() => void load());
  });

  onMount(() => {
    if (!desktop) loading = false;
    const refresh = () => { now = Date.now(); };
    const timer = window.setInterval(refresh, 60_000);
    window.addEventListener('focus', refresh);
    return () => { active = false; window.clearInterval(timer); window.removeEventListener('focus', refresh); };
  });

  async function finishedTasks(): Promise<PlannerTask[]> {
    const items: PlannerTask[] = [];
    let cursor: string | null = null;
    do {
      const query: Record<string, unknown> = { status: 'done', limit: 100 };
      if (cursor) query.cursor = cursor;
      const page: PlannerTaskPage = await invoke<PlannerTaskPage>('planner_list_tasks', { query });
      items.push(...page.items);
      cursor = page.next_cursor;
    } while (cursor);
    // Listed oldest first; the last finished come first here.
    return items.sort((a, b) => b.updated_at.localeCompare(a.updated_at));
  }

  async function allFolders(): Promise<PlannerProject[]> {
    const items: PlannerProject[] = [];
    let cursor: string | null = null;
    do {
      const query: Record<string, unknown> = { limit: 100 };
      if (cursor) query.cursor = cursor;
      const page: PlannerProjectPage = await invoke<PlannerProjectPage>('planner_list_projects', { query });
      items.push(...page.items);
      cursor = page.next_cursor;
    } while (cursor);
    return items;
  }

  async function allGoals(): Promise<PlannerGoal[]> {
    const items: PlannerGoal[] = [];
    let cursor: string | null = null;
    do {
      const query: Record<string, unknown> = { limit: 100 };
      if (cursor) query.cursor = cursor;
      const page: PlannerGoalPage = await invoke<PlannerGoalPage>('planner_list_goals', { query });
      items.push(...page.items);
      cursor = page.next_cursor;
    } while (cursor);
    return items;
  }

  // Every planned block not over yet, from now through the longest span one read allows, by start.
  async function blocksAhead(): Promise<PlannerBlock[]> {
    const from = Date.now();
    const query: PlannerBlockQuery = { from: new Date(from).toISOString(), to: new Date(from + 366 * 1_440 * 60_000).toISOString(), limit: 500 };
    const items: PlannerBlock[] = [];
    let cursor: string | null = null;
    do {
      const page: PlannerBlockPage = await invoke<PlannerBlockPage>('planner_list_blocks', { query: cursor ? { ...query, cursor } : query });
      items.push(...page.items);
      cursor = page.next_cursor;
    } while (cursor);
    return items.filter((block) => block.status === 'planned');
  }

  async function load() {
    const current = ++loadRequest;
    try {
      const [open, hours, history, goalList, blocks, folderList] = await Promise.all([
        invoke<PlannerTask[]>('planner_list_open_tasks'),
        // The owner's zone reads the dues; without it the device's zone stands in.
        invoke<PlannerAvailability>('planner_get_availability').catch(() => null),
        historyOpen ? finishedTasks() : Promise.resolve(null),
        // Without goals every task sits in its due group.
        allGoals().catch(() => null),
        // Without them no goal offers 일정 잡기: a goal already scheduled would be planned twice.
        blocksAhead().catch(() => null),
        // Without them the page lists every task, and a new one goes to the Inbox.
        allFolders().catch(() => null),
      ]);
      if (!active || current !== loadRequest) return;
      tasks = open;
      if (goalList) goals = goalList;
      if (folderList) {
        folders = folderList;
        // Folders are never deleted, but a restored backup may lack the chosen one.
        if (folder && !folderList.some((item) => item.id === folder)) folder = '';
      }
      ahead = blocks;
      if (hours) {
        zone = hours.time_zone;
        hasHours = hours.rules.length > 0;
      }
      // A closed disclosure reads the finished tasks again when it opens.
      finished = history;
      loadFailed = false;
    } catch {
      if (!active || current !== loadRequest) return;
      loadFailed = true;
      error = '할 일을 불러오지 못했습니다. 잠시 뒤 다시 시도해 주세요.';
    } finally {
      if (active && current === loadRequest) loading = false;
    }
  }

  async function retry() {
    error = '';
    loading = !tasks.length;
    await load();
  }

  async function toggleHistory(open: boolean) {
    historyOpen = open;
    if (!open || finished || !desktop) return;
    historyLoading = true;
    try {
      const history = await finishedTasks();
      if (active && historyOpen) finished = history;
    } catch (reason) {
      if (active) error = plannerError(reason);
    } finally {
      if (active) historyLoading = false;
    }
  }

  async function focus(id: string) {
    await tick();
    document.getElementById(id)?.focus();
  }

  // The checkbox to focus once `task` leaves `list`: the next row, else the previous, else the add button.
  function neighbour(task: PlannerTask, list: PlannerTask[]): string {
    const index = list.findIndex((item) => item.id === task.id);
    const next = list[index + 1] ?? list[index - 1];
    return next ? `planner-task-check-${next.id}` : 'planner-task-add';
  }

  // One write, then the list again. A stale version or a task gone meanwhile reads the list and says why.
  async function run(action: () => Promise<unknown>, success: string, inForm = false): Promise<boolean> {
    if (busy) return false;
    busy = true;
    error = '';
    feedback = '';
    formError = '';
    try {
      await action();
      feedback = success;
      onchange();
      await load();
      return true;
    } catch (reason) {
      const stale = isStale(reason);
      const code = plannerErrorCode(reason);
      const message = stale ? (inForm ? STALE_FORM : STALE) : plannerError(reason);
      if (inForm) formError = message;
      else error = message;
      // A loop is refused when another device made a picked task wait for this one: reading again shows which.
      if (stale || code === 'not_found' || code === 'dependency_cycle') {
        onchange();
        await load();
        const edited = editing ? tasks.find((task) => task.id === editing) : undefined;
        // The edited task is gone: its form goes with it.
        if (editing && !edited) {
          error = MISSING;
          formError = '';
          editing = null;
        } else {
          if (edited) rebase(edited);
          // The form's task is still there, so a task it was to wait for is gone.
          if (inForm && code === 'not_found') await dropGone();
        }
      }
      return false;
    } finally {
      busy = false;
    }
  }

  // `seed`: a 말로 적기 draft the form starts from; `done` hears whether it became a task.
  async function startAdd(seed?: PlannerTaskDraft, done?: (added: boolean) => void) {
    editing = '';
    formError = '';
    estimateField = null;
    planAfter = null;
    feedback = '';
    returnFocus = 'planner-task-add';
    draft = emptyDraft(defaultFolder());
    if (seed) {
      const due = seed.due_at ? zonedParts(Date.parse(seed.due_at), zone) : seed.due_date ? { date: seed.due_date, time: null } : null;
      Object.assign(draft, { title: seed.title, date: due?.date ?? '', time: due?.time ?? null });
    }
    captured = done ?? null;
    detailsOpen = false;
    pick = '';
    await focus('planner-task-title-new');
  }

  function draftOf(task: PlannerTask): Draft {
    const due = taskDue(task, zone);
    return {
      title: task.title, description: task.description ?? '', date: due?.date ?? '', time: due?.time ?? null, reminder: task.reminder_minutes,
      priority: task.priority, depends_on: [...task.depends_on], splittable: task.splittable, session: task.session ? { ...task.session } : null,
      project_id: task.project_id,
      // The base, not the current estimate: stating learning's numbers would apply its correction twice.
      p50: task.estimate ? String(task.estimate.base.p50_minutes) : '', p90: task.estimate ? String(task.estimate.base.p90_minutes) : '',
    };
  }

  // Where a new task goes: the chosen folder unless it is archived, else the Inbox.
  function defaultFolder(): string {
    const chosen = folders?.find((item) => item.id === folder);
    return chosen && !chosen.archived ? chosen.id : inbox?.id ?? '';
  }

  // A folder's name by id; '' when the folders are not read.
  function folderOf(id: string): string {
    const found = folders?.find((item) => item.id === id);
    return found ? folderName(found) : '';
  }

  // How a message names a folder: 기본 폴더 as it is, any other as ‘이름’ 폴더.
  function folderPhrase(id: string): string {
    const name = folderOf(id);
    if (!name) return '';
    return name === '기본 폴더' && id === inbox?.id ? name : `‘${name}’ 폴더`;
  }

  // `planning`: 계획하기 on a task without an estimate, which the form asks for first.
  async function startEdit(task: PlannerTask, planning = false) {
    editing = task.id;
    formError = '';
    estimateField = null;
    planAfter = planning ? task.id : null;
    feedback = '';
    returnFocus = planning ? `planner-task-plan-${task.id}` : `planner-task-edit-${task.id}`;
    draft = draftOf(task);
    base = draftOf(task);
    pick = '';
    detailsOpen = planning || task.priority !== DEFAULT_PRIORITY || task.depends_on.length > 0 || task.splittable || task.session !== null;
    // Finished tasks it waits for are named once the finished ones are read.
    if (task.depends_on.some((id) => !tasks.some((item) => item.id === id))) void lookupDone();
    await focus(planning ? `planner-task-p50-${task.id}` : `planner-task-title-${task.id}`);
  }

  // What 계획하기 asks to plan: the task, then the open tasks it waits for, directly or not, which the plan takes in too.
  function planRequest(task: PlannerTask): PlanRequest {
    const chain: PlannerTask[] = [];
    const seen = new Set<string>();
    const queue = [task.id];
    while (queue.length) {
      const id = queue.shift()!;
      const open = tasks.find((item) => item.id === id);
      if (!open || seen.has(id)) continue;
      seen.add(id);
      chain.push(open);
      queue.push(...open.depends_on);
    }
    return { title: task.title, task: { id: task.id, title: task.title, tasks: $state.snapshot(chain) } };
  }

  // 계획하기: the plan opens for a task with an estimate; one without gets its form at 예상 시간 first.
  async function planTask(task: PlannerTask) {
    if (!onplan || busy || editing !== null) return;
    if (task.estimate) onplan(planRequest(task));
    else await startEdit(task, true);
  }

  // After the estimate 계획하기 asked for was saved: the plan opens for the task as read again.
  function planSaved(id: string) {
    planAfter = null;
    const task = tasks.find((item) => item.id === id);
    if (task?.estimate && onplan && plannable(task)) onplan(planRequest(task));
  }

  // Tells the 말로 적기 draft the form held how it ended; false when the form held none.
  function settleCapture(added: boolean): boolean {
    const done = captured;
    captured = null;
    done?.(added);
    return Boolean(done);
  }

  async function closeCapture() {
    capturing = false;
    // A form a draft opened stays an ordinary one.
    captured = null;
    await focus('planner-capture');
  }

  async function openPatterns() {
    if (busy || editing !== null) return;
    error = '';
    feedback = '';
    patterns = true;
  }

  // Exclusions and resets move open tasks' estimates: the list is read again.
  async function closePatterns() {
    patterns = false;
    await focus('planner-patterns');
    await load();
  }

  // A form's 예상 시간 refused before anything was sent: the reason, and focus in the field.
  async function refuseEstimate(message: string, field: 'p50' | 'p90') {
    formError = message;
    estimateField = field;
    detailsOpen = true;
    await focus(`planner-task-${field}-${editing || 'new'}`);
  }

  // Minutes as typed compare by value; an empty field only equals another.
  function sameMinutes(a: string, b: string): boolean {
    const [left, right] = [a.trim(), b.trim()];
    return left === right || (left !== '' && right !== '' && Number(left) === Number(right));
  }

  function setEstimate(field: 'p50' | 'p90', value: string) {
    draft[field] = value;
    if (estimateField === field) estimateField = null;
  }

  // Lists and sessions compare by value.
  function same(a: unknown, b: unknown): boolean {
    return JSON.stringify(a) === JSON.stringify(b);
  }

  // The task changed elsewhere while its form was open: fields the user left alone take the new values.
  function rebase(task: PlannerTask) {
    const fresh = draftOf(task);
    if (base) {
      const kept = base;
      draft = Object.fromEntries((Object.keys(fresh) as (keyof Draft)[]).map((key) => [key, same(draft[key], kept[key]) ? fresh[key] : draft[key]])) as Draft;
      if (!draft.date) Object.assign(draft, { time: null, reminder: null });
      if (!reminderChoices(Boolean(draft.time), clock.format).some(([minutes]) => minutes === draft.reminder)) draft.reminder = null;
    }
    base = fresh;
  }

  async function cancel() {
    editing = null;
    formError = '';
    estimateField = null;
    planAfter = null;
    if (!settleCapture(false)) await focus(returnFocus);
  }

  // Escape inside the form cancels it; an open select keeps Escape for itself.
  function escape(event: KeyboardEvent) {
    if (event.key !== 'Escape' || editing === null || event.target instanceof HTMLSelectElement) return;
    if (!(event.target instanceof Element) || !event.target.closest('.task-form')) return;
    event.preventDefault();
    void cancel();
  }

  function setDate(value: string) {
    draft.date = value;
    if (!value) {
      draft.time = null;
      draft.reminder = null;
    }
  }

  function setTime(time: string | null) {
    draft.time = time;
    // Adding or clearing the time changes the choices; keep only one still offered.
    if (!choices.some(([minutes]) => minutes === draft.reminder)) draft.reminder = null;
  }

  function addFirst() {
    if (!pick || draft.depends_on.includes(pick)) return;
    draft.depends_on = [...draft.depends_on, pick];
    pick = '';
  }

  async function removeFirst(id: string) {
    const index = draft.depends_on.indexOf(id);
    draft.depends_on = draft.depends_on.filter((item) => item !== id);
    // Focus moves to the next 빼기, else the previous, else the picker.
    const next = draft.depends_on[index] ?? draft.depends_on[index - 1];
    await focus(next ? `planner-task-first-${next}` : `planner-task-pick-${editing || 'new'}`);
  }

  // Changing one end of a sitting moves the other when they would cross.
  function setSession(end: keyof PlannerSession, minutes: number) {
    const next = { ...sessionShown, [end]: minutes };
    if (next.min_minutes > next.max_minutes) {
      if (end === 'min_minutes') next.max_minutes = minutes;
      else next.min_minutes = minutes;
    }
    draft.session = next;
  }

  function withStored(choices: number[], stored: number): number[] {
    return choices.includes(stored) ? choices : [...choices, stored].sort((a, b) => a - b);
  }

  // Reads the finished tasks for their titles; false when that failed.
  async function lookupDone(): Promise<boolean> {
    try {
      const list = await finishedTasks();
      if (active) doneLookup = list;
      return true;
    } catch {
      return false;
    }
  }

  // After a save refused for a missing task: picks that are neither open nor finished were deleted.
  async function dropGone() {
    if (editing === null || !(await lookupDone())) return;
    const live = new Set([...tasks, ...(doneLookup ?? [])].map((task) => task.id));
    const kept = draft.depends_on.filter((id) => live.has(id));
    if (kept.length === draft.depends_on.length) return;
    draft.depends_on = kept;
    formError = FIRST_GONE;
  }

  // Only what the form changed; a due moved to another kind replaces the old one.
  function patchOf(task: PlannerTask): PlannerTaskPatch {
    const patch: PlannerTaskPatch = {};
    const title = draft.title.trim();
    if (title !== task.title) patch.title = title;
    const description = draft.description.trim() ? draft.description : null;
    if (description !== (task.description || null)) patch.description = description;
    const before = taskDue(task, zone);
    const moved = (before?.date ?? '') !== draft.date || (before?.time ?? null) !== (draft.date ? draft.time : null);
    if (moved) {
      if (!draft.date) patch.due_at = null;
      else if (draft.time) patch.due_at = zonedInstant(draft.date, draft.time, zone);
      else patch.due_date = draft.date;
    }
    if (draft.date && (moved || draft.reminder !== task.reminder_minutes)) patch.reminder_minutes = draft.reminder;
    if (draft.priority !== task.priority) patch.priority = draft.priority;
    if (!same(draft.depends_on, task.depends_on)) patch.depends_on = [...draft.depends_on];
    if (draft.splittable !== task.splittable) patch.splittable = draft.splittable;
    if (!same(draft.session, task.session)) patch.session = draft.session && { min_minutes: draft.session.min_minutes, max_minutes: draft.session.max_minutes };
    if (draft.project_id && draft.project_id !== task.project_id) patch.project_id = draft.project_id;
    return patch;
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    const title = draft.title.trim();
    if (!title || busy || editing === null) return;
    const edited = editing ? tasks.find((item) => item.id === editing) : undefined;
    if (editing && !edited) return;
    estimateField = null;
    // The estimate is checked before anything is sent, so a refused one leaves nothing half saved.
    const read = estimateInput(draft.p50, draft.p90, Boolean(edited?.estimate));
    if ('error' in read) {
      await refuseEstimate(read.error, read.field);
      return;
    }
    const planning = planAfter !== null && planAfter === editing;
    if (planning && !read.input) {
      await refuseEstimate('계획하려면 예상 시간을 넣어 주세요.', 'p50');
      return;
    }
    if (!edited) {
      const task: PlannerTaskCreate = { title };
      if (draft.description.trim()) task.description = draft.description;
      if (draft.date) {
        if (draft.time) task.due_at = zonedInstant(draft.date, draft.time, zone);
        else task.due_date = draft.date;
        if (draft.reminder !== null) task.reminder_minutes = draft.reminder;
      }
      if (draft.priority !== DEFAULT_PRIORITY) task.priority = draft.priority;
      if (draft.depends_on.length) task.depends_on = [...draft.depends_on];
      if (draft.splittable) task.splittable = true;
      if (draft.session) task.session = { min_minutes: draft.session.min_minutes, max_minutes: draft.session.max_minutes };
      // Without a folder the task goes to the Inbox.
      if (draft.project_id && draft.project_id !== inbox?.id) task.project_id = draft.project_id;
      // Added outside the folder shown, it is not listed: say where it went.
      const elsewhere = folder && draft.project_id && draft.project_id !== folder ? folderPhrase(draft.project_id) : '';
      const estimate = read.input;
      const made: { task?: PlannerTask } = {};
      const added = await run(async () => {
        made.task = await invoke<PlannerTask>('planner_create_task', { task });
        // A new task's estimate needs its id: a second command, with the version just made.
        if (estimate) await invoke<PlannerTask>('planner_set_task_estimate', { id: made.task.id, estimate, expectedVersion: made.task.version });
      }, elsewhere ? `할 일을 ${elsewhere}에 추가했습니다.` : '할 일을 추가했습니다.', true);
      if (added) {
        editing = null;
        if (!settleCapture(true)) await focus('planner-task-add');
      } else if (made.task) {
        // The task exists without its estimate: the form closes rather than add it twice.
        error = `할 일은 추가했지만 예상 시간을 저장하지 못했습니다. ${formError}`;
        formError = '';
        editing = null;
        onchange();
        await load();
        if (!settleCapture(true)) await focus('planner-task-add');
      }
      return;
    }
    const task = edited;
    const patch = patchOf(task);
    const before = draftOf(task);
    const estimate = sameMinutes(draft.p50, before.p50) && sameMinutes(draft.p90, before.p90) ? null : read.input;
    if (!Object.keys(patch).length && !estimate) {
      // Nothing to save: 계획하기 goes on with the estimate the task has.
      if (planning && task.estimate) {
        editing = null;
        await focus(`planner-task-edit-${task.id}`);
        planSaved(task.id);
      } else await cancel();
      return;
    }
    // A task moved out of the folder shown leaves the list: focus goes to its neighbour.
    const leaves = Boolean(folder && patch.project_id && patch.project_id !== folder);
    const next = neighbour(task, ordered);
    const moved = patch.project_id ? folderPhrase(patch.project_id) : '';
    const fields = Object.keys(patch).length;
    const success = !fields ? '예상 시간을 저장했습니다.' : moved && fields === 1 && !estimate ? `할 일을 ${moved}로 옮겼습니다.` : '할 일을 고쳤습니다.';
    const saved = await run(async () => {
      // The estimate first: it keeps the task's version, which the patch then sends.
      if (estimate) await invoke<PlannerTask>('planner_set_task_estimate', { id: task.id, estimate, expectedVersion: task.version });
      if (fields) await invoke<PlannerTask>('planner_update_task', { id: task.id, expectedVersion: task.version, patch });
    }, success, true);
    if (saved) {
      editing = null;
      await focus(leaves ? next : `planner-task-edit-${task.id}`);
      if (planning) planSaved(task.id);
    }
  }

  async function toggle(task: PlannerTask, box: HTMLInputElement) {
    const reopen = task.status === 'done';
    const next = reopen ? `planner-task-check-${task.id}` : neighbour(task, ordered);
    const done = reopen
      ? await run(() => invoke<PlannerTask>('planner_update_task', { id: task.id, expectedVersion: task.version, patch: { status: 'todo' } }), '할 일을 다시 열었습니다.')
      : await run(() => invoke<PlannerTask>('planner_complete_task', { id: task.id, expectedVersion: task.version }), '할 일을 완료했습니다.');
    if (done) await focus(next);
    // A refused change leaves the box as the task is.
    else box.checked = reopen;
  }

  // 집중 on a task without a block (PHASE2-PLAN §2.10); the focus view opens with it. The button stays
  // enabled while busy (a disabled focused button loses its focus in Chromium), so a refusal such as
  // another focus under way is said here with the focus kept.
  async function startFocus(task: PlannerTask) {
    if (busy || !onfocus) return;
    busy = true;
    error = '';
    feedback = '';
    try {
      onfocus(await invoke<PlannerWorkSession>('planner_start_session', { session: { task_id: task.id } }));
    } catch (reason) {
      error = plannerError(reason);
      if (plannerErrorCode(reason) === 'not_found') await load();
    } finally {
      busy = false;
    }
  }

  async function remove(task: PlannerTask) {
    if (busy) return;
    let confirmed = false;
    try { confirmed = await confirmAction(`'${task.title}' 할 일을 삭제할까요?`, '삭제'); }
    catch { error = '확인 창을 열지 못해 삭제하지 않았습니다.'; return; }
    if (!confirmed) return;
    const next = neighbour(task, task.status === 'done' ? finishedShown ?? [] : ordered);
    if (await run(() => invoke('planner_delete_task', { id: task.id, expectedVersion: task.version }), '할 일을 삭제했습니다.')) await focus(next);
  }

  // A notice-made task names its notice by source and board id; the calendar's
  // row for the task carries it resolved (none while it is in 휴지통 or deleted).
  async function openNotice(task: PlannerTask) {
    const due = taskDue(task, zone);
    if (!due) return;
    error = '';
    try {
      const rows = await invoke<CalendarTodo[]>('calendar_todos', { from: addDays(due.date, -1), to: addDays(due.date, 1) });
      const documentId = rows.find((row) => row.id === task.id)?.document_id ?? null;
      if (documentId === null) {
        error = '원문 공지를 열 수 없습니다. 휴지통에 있거나 삭제되었을 수 있습니다.';
        return;
      }
      readerReturn = `planner-task-origin-${task.id}`;
      reader = documentId;
      await tick();
      window.scrollTo({ top: 0, behavior: 'instant' });
    } catch (reason) {
      error = archiveError(reason);
    }
  }

  async function closeReader() {
    reader = null;
    await load();
    await focus(readerReturn);
  }
</script>

<!-- `key` names the form ('new' or the task id), so a form still sliding away never shares an id with the next one.
     The form checks its own fields: a cleared date WebKit calls invalid must not block saving. -->
{#snippet form(key: string)}
  <form class="task-form" novalidate onsubmit={submit} transition:slide>
    <div class="task-row task-title-row">
      <label class="task-field task-title-field"><span class="field-label">제목</span><input id={`planner-task-title-${key}`} bind:value={draft.title} maxlength="200" required placeholder="예: 기말 보고서 쓰기" /></label>
      {#if folderChoices.length > 1}
        <label class="task-field task-folder"><span class="field-label">폴더</span><select bind:value={draft.project_id}>
          {#each folderChoices as choice (choice.id)}<option value={choice.id}>{folderName(choice)}{choice.archived ? ' (보관됨)' : ''}</option>{/each}
        </select></label>
      {/if}
    </div>
    <div class="task-row">
      <label class="task-field"><span class="field-label">마감 날짜 (선택)</span><input type="date" value={draft.date} oninput={(event) => setDate(event.currentTarget.value)} /></label>
      <div class="task-field"><span class="field-label" aria-hidden="true">시간 (선택)</span><TimeField value={draft.time} label="시간 (선택)" optional disabled={!draft.date} onchange={setTime} /></div>
      <label class="task-field"><span class="field-label">알림</span><select bind:value={draft.reminder} disabled={!draft.date}>
        <option value={null}>알림 없음</option>
        {#each choices as [minutes, text] (minutes)}<option value={minutes}>{text}</option>{/each}
      </select></label>
    </div>
    {#if draft.reminder !== null}<p class="footnote task-note">{#if isAndroid}알림·백그라운드에서 알림을 켜 두면 휴대폰에 미리 예약해 앱이 닫혀 있어도 보냅니다. 7일보다 먼 알림은 7일 안으로 들어온 뒤 앱이 열려 있을 때 예약합니다.{:else}Rhythm이 열려 있고 알림·백그라운드에서 알림을 켠 동안 보냅니다. 앱이 꺼져 있던 사이의 알림은 마감이 지나기 전이면 다음 실행 때 보냅니다.{/if}</p>{/if}
    <label class="task-field"><span class="field-label">메모 (선택)</span><textarea bind:value={draft.description} maxlength="20000" rows="3"></textarea></label>
    <details class="task-more" open={detailsOpen} ontoggle={(event) => { detailsOpen = event.currentTarget.open; }}>
      <summary>자세히<span class="task-more-note">{detailsNote}</span></summary>
      <div class="task-more-body">
        <div class="task-estimate">
          <fieldset class="task-estimate-fields">
            <legend class="field-label">예상 시간</legend>
            <label class="task-field"><span class="field-label">보통 (분)</span><input id={`planner-task-p50-${key}`} type="number" min="5" max="100000" step="5" inputmode="numeric" value={draft.p50} aria-invalid={estimateField === 'p50'} oninput={(event) => setEstimate('p50', event.currentTarget.value)} /></label>
            <label class="task-field"><span class="field-label">넉넉히 (분, 선택)</span><input id={`planner-task-p90-${key}`} type="number" min="5" max="100000" step="5" inputmode="numeric" value={draft.p90} placeholder="비우면 자동" aria-invalid={estimateField === 'p90'} oninput={(event) => setEstimate('p90', event.currentTarget.value)} /></label>
            {#if usualMinutes !== null}<span class="task-estimate-span">보통 {durationLabel(usualMinutes)}</span>{/if}
          </fieldset>
          {#if planAfter !== null && planAfter === editing}<p class="footnote task-note task-plan-note">계획하려면 예상 시간이 필요합니다. 보통 걸리는 시간을 넣고 저장하면 일정안을 만듭니다.</p>{/if}
          <p class="footnote task-note">보통은 이보다 빨리 끝날 때와 늦게 끝날 때가 반반인 시간, 넉넉히는 거의 늘 이 안에 끝나는 시간입니다. 5분 단위로 올려 저장하고, 넉넉히를 비우면 보통의 두 배쯤으로 잡습니다.</p>
          {#if learned}<p class="footnote task-note">내 패턴을 반영해 지금은 보통 {durationLabel(learned.p50_minutes)} · 넉넉히 {durationLabel(learned.p90_minutes)}으로 계획합니다.</p>{/if}
        </div>
        <label class="task-field task-priority"><span class="field-label">우선순위</span><select bind:value={draft.priority}>
          {#each priorities as [value, word] (value)}<option {value}>{value} · {word}</option>{/each}
        </select></label>
        <div class="task-field">
          <span class="field-label" id={`planner-task-firsts-${key}`}>먼저 할 일</span>
          {#if draft.depends_on.length}
            <ul class="task-firsts" aria-labelledby={`planner-task-firsts-${key}`}>
              {#each draft.depends_on as id (id)}
                {@const first = firstTask(id)}
                <li class="task-first">
                  <span class="task-first-title">{first.title}</span>
                  {#if first.done}<span class="task-first-note">완료</span>{:else if waiting.has(id)}<span class="task-first-note loop">이 할 일을 기다림</span>{/if}
                  <button type="button" class="text-button" id={`planner-task-first-${id}`} aria-label={`먼저 할 일에서 ${first.title} 빼기`} onclick={() => void removeFirst(id)}>빼기</button>
                </li>
              {/each}
            </ul>
          {/if}
          {#if candidates.length}
            <div class="task-first-add">
              <select id={`planner-task-pick-${key}`} aria-label="먼저 할 일 고르기" bind:value={pick}>
                <option value="">할 일 고르기</option>
                {#each candidates as section (section.id)}<optgroup label={section.heading}>
                  {#each section.tasks as candidate (candidate.id)}<option value={candidate.id} disabled={waiting.has(candidate.id)}>{candidate.title}{waiting.has(candidate.id) ? ' · 이 할 일을 기다림' : ''}</option>{/each}
                </optgroup>{/each}
              </select>
              <button type="button" class="button secondary small" disabled={!pick} onclick={addFirst}>더하기</button>
            </div>
          {:else if !draft.depends_on.length}<p class="footnote task-note">먼저 끝내야 할 다른 할 일이 없습니다.</p>{/if}
        </div>
        <div class="task-split">
          <label class="task-toggle"><input type="checkbox" bind:checked={draft.splittable} />여러 번에 나눠서 해도 됨</label>
          <fieldset class="task-session" disabled={!draft.splittable}>
            <legend class="field-label">한 번에 할 시간</legend>
            <label class="task-field"><span class="field-label">최소</span><select value={sessionShown.min_minutes} onchange={(event) => setSession('min_minutes', Number(event.currentTarget.value))}>
              {#each withStored(sessionChoices, sessionShown.min_minutes) as minutes (minutes)}<option value={minutes}>{durationLabel(minutes)}</option>{/each}
            </select></label>
            <label class="task-field"><span class="field-label">최대</span><select value={sessionShown.max_minutes} onchange={(event) => setSession('max_minutes', Number(event.currentTarget.value))}>
              {#each withStored(sessionChoices, sessionShown.max_minutes) as minutes (minutes)}<option value={minutes}>{durationLabel(minutes)}</option>{/each}
            </select></label>
          </fieldset>
          <p class="footnote task-note">{draft.splittable
            ? '계획할 때 블록 하나를 이 길이 안에서 잡습니다.'
            : '계획할 때 한 블록으로 잡습니다. 연속 집중 한도나 하루 집중 한도보다 길면 그 안에서 나눕니다.'}</p>
        </div>
      </div>
    </details>
    {#if formError}<p class="archive-error" role="alert">{formError}</p>{/if}
    <div class="task-actions">
      <button type="button" class="button secondary small" onclick={() => void cancel()}>취소</button>
      <button class="button small" disabled={busy || !draft.title.trim()}>{key === 'new' ? '추가' : planAfter === key ? '저장하고 계획하기' : '저장'}</button>
    </div>
  </form>
{/snippet}

{#snippet row(task: PlannerTask)}
  {@const done = task.status === 'done'}
  {@const due = dueLabel(task)}
  {@const overdue = !done && task.due_at !== null && Date.parse(task.due_at) <= now}
  {@const first = waitsFor(task)}
  {@const next = done ? null : ahead?.find((block) => block.task_id === task.id) ?? null}
  <li class="task" class:done>
    {#if editing === task.id}{@render form(task.id)}
    {:else}
      <label class="task-check"><input type="checkbox" id={`planner-task-check-${task.id}`} checked={done} disabled={busy || !desktop} onchange={(event) => void toggle(task, event.currentTarget)} /><span class="sr-only">{task.title} {done ? '완료함' : '완료 표시'}</span></label>
      <div class="task-body">
        <span class="task-title">{task.title}</span>
        <span class="notice-meta">
          {#if due}<span class="task-due" class:overdue>{due}</span>{/if}
          {#if task.status === 'in_progress'}<span>진행 중</span>{/if}
          {#if !done && task.estimate}<span>예상 {durationLabel(task.estimate.p50_minutes)}</span>{/if}
          {#if next}<span>{nextLabel(next)}</span>{/if}
          {#if !done && task.priority !== DEFAULT_PRIORITY}<span>우선순위 {priorityWord(task.priority)}</span>{/if}
          {#if !done && first}<span>먼저 할 일: {first}</span>{/if}
          {#if task.reminder_minutes !== null && !done}<span class="task-reminder"><Icon name="bell" size={12} />알림 {reminderLabel(task.reminder_minutes, !task.due_all_day, clock.format)}</span>{/if}
          {#if task.origin?.kind === 'notice'}<span>공지에서 만듦</span>{:else if task.origin?.kind === 'cybercampus'}<span>사이버캠퍼스 과제에서 만듦</span>{/if}
          {#if !folder && task.project_id !== inbox?.id && folderOf(task.project_id)}<span class="task-folder-name">폴더: {folderOf(task.project_id)}</span>{/if}
        </span>
        {#if task.description}<span class="task-memo">{task.description}</span>{/if}
      </div>
      <div class="task-buttons">
        {#if task.origin?.kind === 'notice' && task.due_at !== null}<button class="text-button" id={`planner-task-origin-${task.id}`} disabled={editing !== null} aria-label={`${task.title} 원문 보기`} onclick={() => void openNotice(task)}>원문</button>
        {:else if task.origin?.kind === 'cybercampus' && ontasks}<button class="text-button" disabled={editing !== null} aria-label={`${task.title} 과제·마감에서 보기`} onclick={ontasks}>과제·마감</button>{/if}
        {#if desktop && !done && onfocus}<button class="text-button" disabled={editing !== null} aria-label={`${task.title} 집중 시작`} onclick={() => void startFocus(task)}>집중</button>{/if}
        {#if onnotes}<button class="text-button" disabled={editing !== null} aria-label={`${task.title} 노트`} onclick={() => onnotes(task)}>노트</button>{/if}
        {#if desktop && onplan && plannable(task)}<button class="text-button" id={`planner-task-plan-${task.id}`} disabled={busy || editing !== null} aria-label={`${task.title} 계획하기`} onclick={() => void planTask(task)}>계획하기</button>{/if}
        {#if desktop && !done}<button class="text-button" id={`planner-task-edit-${task.id}`} disabled={busy || editing !== null} aria-label={`${task.title} 수정`} onclick={() => void startEdit(task)}>수정</button>{/if}
        {#if desktop}<button class="text-button danger" disabled={busy || editing !== null} aria-label={`${task.title} 삭제`} onclick={() => void remove(task)}>삭제</button>{/if}
      </div>
    {/if}
  </li>
{/snippet}

<svelte:window onkeydown={escape} />

{#if reader !== null}
  {#key reader}<DocumentReader id={reader} {enabledSources} {ai} onclose={() => void closeReader()} onchange={() => {}} onopen={(id) => { reader = id; }} {oncalendar} {onplan} />{/key}
{:else if patterns}
  <div class="planner-tasks"><EstimationProfile {zone} onclose={() => void closePatterns()} /></div>
{:else}
<div class="planner-tasks" aria-busy={loading || busy} in:fade>
  {#if desktop && folders}
    <PlannerFolders {folders} {counts} total={tasks.length} bind:selected={folder} bind:showArchived disabled={busy || editing !== null}
      onsaved={(message) => { error = ''; feedback = message; }} onreload={load} />
  {/if}
  <div class="tasks-toolbar">
    <p class="archive-feedback" role="status" aria-live="polite">{feedback}</p>
    {#if desktop && editing === null}
      <span class="tasks-actions">
        <button id="planner-patterns" class="button secondary small" disabled={busy || loading} onclick={() => void openPatterns()}>내 패턴</button>
        {#if capture}<button id="planner-capture" class="button secondary small" aria-expanded={capturing} aria-controls={capturing ? 'planner-capture-tasks-panel' : undefined} disabled={busy || loading}
          onclick={() => { if (capturing) void closeCapture(); else { error = ''; feedback = ''; capturing = true; } }}>말로 적기</button>{/if}
        {#if onplan}<button class="button secondary small" disabled={busy} onclick={() => onplan({ title: '' })}>계획 세우기</button>{/if}
        <button id="planner-task-add" class="button small" disabled={busy || loading || loadFailed} onclick={() => void startAdd()}><Icon name="plus" size={15} />할 일 추가</button>
      </span>
    {/if}
  </div>
  {#if !desktop}<p class="footnote">데스크톱 앱에서 할 일을 만들고 저장할 수 있습니다.</p>{/if}
  {#if hasHours === false}<p class="footnote hours-note">할 일로 계획을 세우려면 계획에 쓸 가용 시간이 필요합니다.<button class="text-button" onclick={onsettings}>가용 시간 정하기</button></p>{/if}
  {#if error}<p class="archive-error" role="alert">{error}{#if loadFailed}<button class="text-button" disabled={loading} onclick={() => void retry()}>다시 시도</button>{/if}</p>{/if}
  {#if desktop && capture && capturing}
    <PlannerCapture kind="tasks" {zone} folder={captureFolder} destination={captureDestination} locked={busy || editing !== null}
      onadded={() => { onchange(); void load(); }} onedit={(seed, done) => void startAdd(seed, done)} onassistant={() => onassistant?.()} onclose={() => void closeCapture()} />
  {/if}
  {#if editing === ''}{@render form('new')}{/if}
  {#if loading}<p class="loading" role="status">할 일을 불러오는 중입니다…</p>
  {:else if desktop && !(loadFailed && !tasks.length)}
    {#each sections as section (section.id)}
      {@const next = section.goal ? nextBlock(section.id) : null}
      <section class="task-section" aria-labelledby={`planner-section-${section.id}`}>
        <div class="section-head">
          <h2 class="settings-group-title" id={`planner-section-${section.id}`}>{section.heading} <span class="section-count">{section.tasks.length}개</span></h2>
          <span class="goal-actions">
          {#if next}<span class="goal-next">{nextLabel(next)}</span>
          {:else if section.goal && onplan && ahead}<button class="text-button" disabled={busy || editing !== null} aria-label={`${section.heading} 일정 잡기`}
            onclick={() => onplan({ title: section.heading, goal: { id: section.id, title: section.heading, tasks: $state.snapshot(section.all) } })}>일정 잡기</button>{/if}
          {#if desktop && section.goal}<TemplateSave goal={{ id: section.id, title: section.heading }} disabled={busy || editing !== null} onsaved={(template) => { error = ''; feedback = `'${template.name}' 틀로 저장했습니다. 내 패턴에서 이름을 바꾸거나 지울 수 있습니다.`; }} />{/if}
          </span>
        </div>
        <ul class="task-list" aria-label={section.heading}>{#each section.tasks as task (task.id)}{@render row(task)}{/each}</ul>
      </section>
    {:else}
      {#if editing !== '' && folder}
        <div class="empty-state tasks-empty"><span class="empty-icon"><Icon name="todos" size={30} /></span><h2>이 폴더에 남은 할 일이 없습니다</h2><p>폴더를 고른 채 할 일을 추가하면 이 폴더에 들어갑니다. 다른 할 일은 수정에서 폴더를 바꿔 옮길 수 있습니다.</p></div>
      {:else if editing !== ''}
        <div class="empty-state tasks-empty"><span class="empty-icon"><Icon name="todos" size={30} /></span><h2>남은 할 일이 없습니다</h2><p>할 일 추가로 해야 할 일과 마감을 적어 두면 마감이 가까운 순서로 모아 보여 줍니다.</p></div>
      {/if}
    {/each}
    <details class="task-history" open={historyOpen} ontoggle={(event) => void toggleHistory(event.currentTarget.open)}>
      <summary>완료한 할 일{finishedShown ? ` ${finishedShown.length}개` : ''}</summary>
      {#if historyLoading}<p class="loading" role="status">완료한 할 일을 불러오는 중입니다…</p>
      {:else if finishedShown?.length}
        <ul class="task-list" aria-label="완료한 할 일">{#each finishedShown.slice(0, historyShown) as task (task.id)}{@render row(task)}{/each}</ul>
        {#if finishedShown.length > historyShown}<button class="text-button" onclick={() => historyShown += historyStep}>{Math.min(historyStep, finishedShown.length - historyShown)}개 더 보기</button>{/if}
      {:else if finishedShown}<p class="muted">{folder ? '이 폴더에 완료한 할 일이 없습니다.' : '완료한 할 일이 없습니다.'}</p>{/if}
    </details>
  {/if}
</div>
{/if}

<style>
  .planner-tasks { display: grid; gap: 12px; max-width: 820px; }
  .tasks-toolbar { display: flex; align-items: center; justify-content: space-between; gap: 12px; min-height: 28px; }
  .tasks-toolbar .archive-feedback { margin: 0; }
  .tasks-actions { display: flex; gap: 6px; margin-left: auto; }
  .hours-note { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 8px; }
  .task-section { display: grid; gap: 4px; }
  .section-head { display: flex; flex-wrap: wrap; align-items: baseline; justify-content: space-between; gap: 2px 12px; }
  .section-head .settings-group-title { margin-bottom: 0; }
  .goal-next { font-size: 12px; color: var(--secondary); font-variant-numeric: tabular-nums; }
  .goal-actions { display: inline-flex; flex-wrap: wrap; align-items: baseline; gap: 2px 12px; }
  .section-count { margin-left: 4px; font-weight: 500; color: var(--secondary); font-variant-numeric: tabular-nums; }
  .task-list { display: grid; gap: 2px; }
  .task { display: grid; grid-template-columns: auto minmax(0, 1fr) auto; gap: 10px; align-items: start; padding: 8px 10px; border-radius: 6px; }
  .task:hover { background: var(--hover); }
  .task:has(.task-form) { display: block; padding: 0; }
  .task-check { padding-top: 2px; }
  .task-body { display: grid; gap: 3px; min-width: 0; }
  .task-title { font-size: 14px; font-weight: 550; line-height: 1.45; overflow-wrap: anywhere; }
  .task.done .task-title { text-decoration: line-through; color: var(--muted); }
  .task-due { font-weight: 600; color: var(--secondary); }
  .task-due.overdue { color: var(--danger); }
  .task-reminder { display: inline-flex; align-items: center; gap: 3px; }
  .task-memo { font-size: 12px; color: var(--secondary); white-space: pre-wrap; overflow-wrap: anywhere; display: -webkit-box; -webkit-line-clamp: 3; line-clamp: 3; -webkit-box-orient: vertical; overflow: hidden; }
  .task-buttons { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 2px; }
  .task-form { display: grid; gap: 8px; padding: 12px; border: 1px solid var(--line); border-radius: 8px; background: var(--surface); }
  .task-row { display: flex; gap: 8px 12px; flex-wrap: wrap; align-items: flex-end; }
  .task-title-field { flex: 1 1 260px; }
  .task-folder { flex: 0 1 200px; }
  .task-field { display: grid; gap: 4px; min-width: 0; }
  .task-field .field-label { color: var(--secondary); }
  .task-field input, .task-field select, .task-field textarea { width: 100%; min-width: 0; font: inherit; font-size: 13px; color: var(--text); background: var(--field); border: 1px solid var(--line-strong); border-radius: 6px; padding: 4px 8px; }
  .task-field textarea { min-height: 60px; padding: 6px 8px; resize: vertical; }
  .task-field select:disabled, .task-field input:disabled { opacity: .55; }
  .task-note { margin: 0; }
  .task-more > summary { width: fit-content; cursor: pointer; padding: 2px 0; font-size: 13px; color: var(--secondary); }
  .task-more > summary:hover { color: var(--text); }
  .task-more-note { margin-left: 8px; font-size: 12px; color: var(--muted); }
  .task-more-body { display: grid; gap: 10px; margin-top: 6px; padding: 10px 12px; border: 1px solid var(--line); border-radius: 8px; }
  .task-priority { justify-self: start; }
  .task-estimate { display: grid; gap: 4px; }
  .task-estimate-fields { display: flex; flex-wrap: wrap; align-items: flex-end; gap: 4px 12px; margin: 0; padding: 0; border: 0; }
  .task-estimate-fields legend { width: 100%; margin-bottom: 4px; padding: 0; color: var(--secondary); }
  .task-estimate-fields .task-field { width: 128px; }
  .task-estimate-fields input { font-variant-numeric: tabular-nums; }
  .task-estimate-fields input[aria-invalid=true] { border-color: var(--danger); }
  .task-estimate-span { padding-bottom: 5px; font-size: 12px; color: var(--secondary); font-variant-numeric: tabular-nums; }
  .task-plan-note { color: var(--text); font-weight: 550; }
  .task-firsts { display: flex; flex-wrap: wrap; gap: 4px 6px; }
  .task-first { display: inline-flex; align-items: center; gap: 6px; min-width: 0; max-width: 100%; padding: 1px 4px 1px 10px; border: 1px solid var(--line-strong); border-radius: 13px; font-size: 12px; }
  .task-first-title { min-width: 0; overflow-wrap: anywhere; }
  .task-first-note { color: var(--secondary); white-space: nowrap; }
  .task-first-note.loop { color: var(--danger); }
  .task-first-add { display: flex; flex-wrap: wrap; gap: 6px; align-items: center; }
  .task-first-add select { flex: 1 1 220px; width: auto; }
  .task-split { display: grid; gap: 6px; }
  .task-toggle { display: inline-flex; align-items: center; gap: 6px; justify-self: start; font-size: 13px; }
  .task-session { display: flex; flex-wrap: wrap; align-items: flex-end; gap: 4px 12px; margin: 0; padding: 0; border: 0; }
  .task-session legend { width: 100%; margin-bottom: 4px; padding: 0; color: var(--secondary); }
  .task-session:disabled .field-label { opacity: .55; }
  .task-actions { display: flex; justify-content: flex-end; gap: 6px; }
  .tasks-empty { min-height: 0; padding: 48px 24px 40px; }
  .task-history { display: grid; gap: 6px; }
  .task-history summary { cursor: pointer; padding: 8px 0; font-size: 13px; color: var(--secondary); }
  .task-history > .text-button { justify-self: start; }
  @media (max-width: 640px) {
    .task { grid-template-columns: auto minmax(0, 1fr); }
    .task-buttons { grid-column: 2; justify-content: flex-start; }
  }
  /* The phone (PHASE6-PLAN §2.1–2.2): one column as on a narrow window, the row's buttons under it (the
     rule above), the form in place. Rows are 16 px titles behind a 44 px check, and every button,
     field and toggle is at least 44 px; nothing waits for a pointer. */
  :global(:root[data-form=phone]) .tasks-toolbar { flex-wrap: wrap; }
  :global(:root[data-form=phone]) .tasks-actions { flex-wrap: wrap; margin-left: 0; }
  :global(:root[data-form=phone]) .tasks-actions .button { min-height: 44px; }
  :global(:root[data-form=phone]) .task { gap: 0 6px; padding: 2px 0; }
  :global(:root[data-form=phone]) .task:hover { background: transparent; }
  :global(:root[data-form=phone]) .task-check { display: grid; place-items: center; width: 44px; height: 44px; padding: 0; }
  :global(:root[data-form=phone]) .task-check input { width: 20px; height: 20px; margin: 0; }
  :global(:root[data-form=phone]) .task-body { gap: 4px; padding-top: 10px; }
  :global(:root[data-form=phone]) .task-title { font-size: 16px; }
  :global(:root[data-form=phone]) .task-body .notice-meta { font-size: 13px; }
  :global(:root[data-form=phone]) .task-memo { font-size: 14px; }
  :global(:root[data-form=phone]) .task-buttons { gap: 0; margin-left: -12px; }
  :global(:root[data-form=phone]) .task-buttons .text-button { min-height: 44px; padding: 0 12px; }
  :global(:root[data-form=phone]) :is(.section-head, .hours-note) .text-button, :global(:root[data-form=phone]) .task-history > .text-button { min-height: 44px; }
  :global(:root[data-form=phone]) .goal-next { font-size: 13px; }
  :global(:root[data-form=phone]) .task-history summary { display: flex; align-items: center; min-height: 44px; padding: 0; font-size: 15px; }
  :global(:root[data-form=phone]) .task-form { gap: 10px; padding: 14px 12px; }
  :global(:root[data-form=phone]) .task-form :global(:is(input:not([type=checkbox]), select, textarea)) { min-height: 44px; font-size: 16px; }
  :global(:root[data-form=phone]) .task-form :global(.segmented button) { min-height: 40px; padding-inline: 16px; font-size: 15px; }
  :global(:root[data-form=phone]) .task-form .field-label { font-size: 14px; }
  :global(:root[data-form=phone]) .task-more > summary { display: flex; align-items: center; min-height: 44px; padding: 0; font-size: 15px; }
  :global(:root[data-form=phone]) .task-more-note { font-size: 13px; }
  :global(:root[data-form=phone]) .task-toggle { min-height: 44px; gap: 10px; font-size: 15px; }
  :global(:root[data-form=phone]) .task-toggle input { width: 20px; height: 20px; margin: 0; }
  :global(:root[data-form=phone]) .task-estimate-fields .task-field { width: calc(50% - 6px); }
  :global(:root[data-form=phone]) .task-first { min-height: 44px; border-radius: 22px; font-size: 14px; }
  :global(:root[data-form=phone]) .task-first .text-button { min-height: 44px; padding-inline: 10px; }
  :global(:root[data-form=phone]) :is(.task-actions, .task-first-add) .button { min-height: 44px; }
  :global(:root[data-form=phone]) .task-actions .button { flex: 1; font-size: 16px; }
</style>
