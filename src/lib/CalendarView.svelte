<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { save } from '@tauri-apps/plugin-dialog';
  import type { CalendarExport, CalendarNoticeDates, CalendarTodo, CampusCafeteria, CampusDormMenu, CampusEvent, CybercampusTask, NoticeDate, PlannerAvailability, PlannerBlock, PlannerBlockPage, PlannerBlockQuery, PlannerCommitment, PlannerListedCommitment, PlannerSemesterSettings, PlannerTask, PlannerTaskPage, PlannerTaskQuery, TodoInput, TodoPrefill } from './types';
  import type { ExamPrepRequest } from './ExamPrepFlow.svelte';
  import { archiveError, localDayKey, noticeDateMark, noticeDateMeta, noticeDateOn, noticeDateTodo, taskTodo, wallTime } from './archive-format';
  import { confirmAction } from './confirm';
  import { clock } from './clock.svelte';
  import { addDays, blockTime, durationLabel, listCommitments, repeatLabel, spannedDays, systemZone, zonedInstant, zonedParts, type CommitmentOutcome } from './planner';
  import { cafeteria, cafeteriaMeta, cafeteriaOf, campusEvents, covers, dishLine, dormMenus, spanLabel, weeklyMenus } from './campus';
  import CommitmentDialog from './CommitmentDialog.svelte';
  import Icon from './Icon.svelte';
  import PlannerCapture from './PlannerCapture.svelte';
  import TermOverview from './TermOverview.svelte';
  import TimeField from './TimeField.svelte';
  import { fade, slide } from './motion';
  import { isAndroid } from './platform';
  import { exportFile, exportTarget } from './phone-files';

  let { desktop, planner = false, semester = false, campus = false, capture = false, onassistant, selected = $bindable(), prefill = $bindable(), focus = $bindable(), view = $bindable('month'), week = $bindable(''), revision = 0, onexamprep, onsemester, tasks, ontasks, onopen }: {
    desktop: boolean;
    // 계획 is on: the month shows appointments and the day panel the appointments and blocks of the day (PHASE3-PLAN §2.9).
    planner?: boolean;
    // 학기 is on too: the 약속 dialog offers kinds (약속, 수업, 시험), terms and places.
    semester?: boolean;
    // 생활 정보 is on: the month shows the academic calendar's rows and the day panel the dormitory's menu week too.
    campus?: boolean;
    // The AI 도우미 is on too: the day panel's 말로 적기 reads a note into appointments (PlannerCapture).
    capture?: boolean;
    // Opens 설정 › AI 도우미.
    onassistant?: () => void;
    // Owned by the archive view, so returning from the reader keeps the day.
    selected: string;
    // A form requested from another page; cleared once opened so returning from the reader does not reopen it.
    prefill: TodoPrefill | null;
    // Element ID to focus after the next load, when returning from a linked todo's notice.
    focus: string;
    // 달 or 학기 (TermOverview, DECISIONS D42); 학기 shows while 학기 and its 캘린더에 학기 보기 switch are on, else the month does.
    view?: 'month' | 'term';
    // A week's Monday for 학기 to show and focus once (a clicked 과부하 주 alert); the month shows that day without 학기.
    week?: string;
    // App's count of planner writes, which 학기 reads its loads again on.
    revision?: number;
    // Opens 시험 준비 on an exam of 학기's week; set while the planner is on.
    onexamprep?: (request: ExamPrepRequest) => void;
    // Opens 설정 › 학기.
    onsemester?: () => void;
    // Open eClass deadlines; the archive view owns their rule.
    tasks: CybercampusTask[];
    ontasks: () => void;
    onopen: (documentId: number, target: string) => void;
  } = $props();

  const weekdays = ['일', '월', '화', '수', '목', '금', '토'];
  const cellLimit = 3;
  // The phone's month (PHASE6-PLAN §2.1): a day shows its number and a dot for each of its first
  // entries, the chosen day's list under the grid says what they are.
  const phone = isAndroid;
  let today = $state(localDayKey(new Date()));
  let month = $derived(selected.slice(0, 7));
  let todos = $state<CalendarTodo[]>([]);
  // Dates found in notice text: saved notices', plus every notice's deadlines when chosen.
  let dates = $state<NoticeDate[]>([]);
  let allDeadlines = $state(false);
  let loading = $state(false);
  let error = $state('');
  let feedback = $state('');
  let busy = $state(false);
  // The todo being edited (a task id), '' while adding one, null otherwise.
  let editing = $state<string | null>(null);
  let draft = $state<TodoInput>({ title: '', day: '', time: null, memo: '', reminder_minutes: null });
  // storage/calendar `TIMED_REMINDERS` and `UNTIMED_REMINDERS`; an untimed todo counts from 09:00.
  let reminders = $derived(draft.time
    ? [[0, '제시간'], [10, '10분 전'], [30, '30분 전'], [60, '1시간 전'], [1440, '하루 전']] as const
    : [[0, `당일 ${wallTime('09:00', clock.format)}`], [1440, `전날 ${wallTime('09:00', clock.format)}`]] as const);
  function reminderLabel(todo: CalendarTodo): string {
    const minutes = todo.reminder_minutes;
    if (minutes === null) return '';
    if (!todo.time) return `${minutes ? '전날' : '당일'} ${wallTime('09:00', clock.format)}`;
    return ({ 0: '제시간', 10: '10분 전', 30: '30분 전', 60: '1시간 전', 1440: '하루 전' } as Record<number, string>)[minutes] ?? '';
  }
  function setTime(time: string | null) {
    draft.time = time;
    // Adding or clearing the time changes the choices; keep only one still offered.
    if (!reminders.some(([minutes]) => minutes === draft.reminder_minutes)) draft.reminder_minutes = null;
  }
  // Set while the new-todo form came prefilled; such a form also shows its date.
  let caution = $state<string | null>(null);
  let grid = $state<HTMLElement>();
  let loadRequest = 0;
  let active = true;

  // The planner's part, read with the month while 계획 is on: the appointments' occurrences and the
  // blocks in force, placed on the days of the planner's zone (the device's until it is read).
  interface Timed { key: string; start: string; end: string; title: string; commitment?: PlannerCommitment; block?: PlannerBlock }
  let zone = $state(systemZone());
  let zoneRead = false;
  let commitments = $state<PlannerListedCommitment[]>([]);
  let blocks = $state<PlannerBlock[]>([]);
  // Task titles by id, for the blocks; a deleted task's block has none.
  let titles = $state<Record<string, string>>({});
  let plannerFailed = $state(false);
  let now = $state(Date.now());
  // The 약속 dialog: the appointment to change (null to add one) and the day a new one starts on.
  let commitmentDialog = $state<{ commitment: PlannerCommitment | null; date: string } | null>(null);
  // 말로 적기, open in the day panel.
  let capturing = $state(false);
  // 생활 정보's part, read with the month while it is on: the academic calendar's all-day rows and the
  // dormitory's menu weeks (each switch of 설정 › 생활 정보 empties its own).
  let campusRows = $state<CampusEvent[]>([]);
  let menus = $state<CampusDormMenu[]>([]);
  // The 학생식당's menu read for the month; the day panel lists a day's dishes (or that it had none).
  let cafeteriaMenu = $state<CampusCafeteria | null>(null);
  let campusFailed = $state(false);
  // 학기's switches, read while it is on: 캘린더에 학기 보기 offers the 학기 view (a failed read offers none).
  let semesterSettings = $state<PlannerSemesterSettings | null>(null);
  let semesterRead = $state(false);
  let termAvailable = $derived(semester && desktop && semesterSettings?.calendar_view === true);
  $effect(() => {
    semesterSettings = null;
    semesterRead = false;
    if (!semester || !desktop) return;
    let current = true;
    void invoke<PlannerSemesterSettings>('planner_get_semester_settings').then((value) => { if (current) semesterSettings = value; })
      .catch(() => { /* The month stays the only view. */ }).finally(() => { if (current) semesterRead = true; });
    return () => { current = false; };
  });
  // 학기 asked for where it cannot show (학기 or its switch off): the month shows the pointed week's day instead.
  $effect(() => {
    if (view !== 'term' || termAvailable || (semester && desktop && !semesterRead)) return;
    untrack(() => {
      view = 'month';
      if (!week) return;
      const day = week;
      week = '';
      void select(day, true);
    });
  });
  async function showView(next: 'month' | 'term') {
    if (view === next) return;
    view = next;
    week = '';
    // The pressed control was replaced with the other view's; its twin keeps the focus.
    await tick();
    document.getElementById(`calendar-view-${next}`)?.focus();
  }
  // A week of 학기 opens the month on it.
  async function showMonth(day: string) {
    view = 'month';
    week = '';
    await select(day, true);
  }
  let timed = $derived.by(() => {
    const days = new Map<string, Timed[]>();
    const put = (entry: Timed) => {
      for (const day of spannedDays(entry.start, entry.end, zone)) days.set(day, [...days.get(day) ?? [], entry]);
    };
    for (const { occurrences, ...commitment } of commitments) {
      for (const occurrence of occurrences) {
        put({ key: `commitment-${commitment.id}-${Date.parse(occurrence.start_at)}`, start: occurrence.start_at, end: occurrence.end_at, title: commitment.title.trim() || '제목 없는 약속', commitment });
      }
    }
    for (const block of blocks) put({ key: `block-${block.id}`, start: block.start_at, end: block.end_at, title: titles[block.task_id] ?? '삭제된 할 일', block });
    for (const entries of days.values()) entries.sort((a, b) => Date.parse(a.start) - Date.parse(b.start) || a.key.localeCompare(b.key));
    return days;
  });

  function parse(day: string): Date {
    const [year, monthNumber, date] = day.split('-').map(Number);
    return new Date(year, monthNumber - 1, date);
  }
  function shift(day: string, days: number): string {
    const date = parse(day);
    date.setDate(date.getDate() + days);
    return localDayKey(date);
  }
  function shiftMonth(delta: number) {
    const date = parse(`${month}-01`);
    const target = new Date(date.getFullYear(), date.getMonth() + delta, 1);
    // Keep the day of month where the target month has it.
    const last = new Date(target.getFullYear(), target.getMonth() + 1, 0).getDate();
    target.setDate(Math.min(Number(selected.slice(8, 10)), last));
    selected = localDayKey(target);
  }
  // Whole weeks from the Sunday on or before the 1st through the Saturday on or after the last day.
  let weeks = $derived.by(() => {
    const first = parse(`${month}-01`);
    const start = new Date(first.getFullYear(), first.getMonth(), 1 - first.getDay());
    const last = new Date(first.getFullYear(), first.getMonth() + 1, 0);
    const end = new Date(last.getFullYear(), last.getMonth(), last.getDate() + 6 - last.getDay());
    const rows: string[][] = [];
    for (let day = start; day <= end; day = new Date(day.getFullYear(), day.getMonth(), day.getDate() + 1)) {
      if (day.getDay() === 0) rows.push([]);
      rows[rows.length - 1].push(localDayKey(day));
    }
    return rows;
  });
  let range = $derived({ from: weeks[0][0], to: weeks[weeks.length - 1][6] });

  $effect(() => {
    const { from, to } = range;
    // Turning 계획 or 생활 정보 on or off reads the month again, with or without its part.
    void planner;
    void campus;
    if (desktop) untrack(() => void load(from, to));
  });
  $effect(() => {
    const request = prefill;
    if (!request || !desktop) return;
    prefill = null;
    void startPrefill(request);
  });
  onMount(() => {
    const refresh = () => { today = localDayKey(new Date()); now = Date.now(); };
    const timer = window.setInterval(refresh, 60_000);
    window.addEventListener('focus', refresh);
    return () => { active = false; window.clearInterval(timer); window.removeEventListener('focus', refresh); };
  });

  async function load(from = range.from, to = range.to) {
    const current = ++loadRequest;
    loading = true;
    try {
      const [rows, notices, plan, school] = await Promise.all([
        invoke<CalendarTodo[]>('calendar_todos', { from, to }),
        invoke<CalendarNoticeDates>('calendar_notice_dates', { from, to }),
        // The planner's part is a supplement: its failure leaves the rest of the month.
        planner && desktop ? loadPlanner(from, to).catch(() => null) : Promise.resolve(undefined),
        // So is 생활 정보's.
        campus && desktop ? Promise.all([campusEvents(from, to), dormMenus(from, to), cafeteria(from, to)]).catch(() => null) : Promise.resolve(undefined),
      ]);
      if (active && current === loadRequest) {
        todos = rows;
        dates = notices.dates;
        allDeadlines = notices.all_deadlines;
        if (plan !== null) ({ commitments, blocks, titles } = plan ?? { commitments: [], blocks: [], titles: {} });
        plannerFailed = plan === null;
        if (school !== null) [campusRows, menus, cafeteriaMenu] = school ? [school[0], weeklyMenus(school[1]), school[2]] : [[], [], null];
        campusFailed = school === null;
        now = Date.now();
        error = '';
        if (focus) {
          const target = focus;
          focus = '';
          await tick();
          document.getElementById(target)?.focus({ preventScroll: true });
        }
      }
    } catch (reason) {
      if (active && current === loadRequest) error = archiveError(reason);
    } finally {
      if (active && current === loadRequest) loading = false;
    }
  }

  // The local days `[from, to]` of the month in the planner's zone: its appointments with their
  // occurrences, its blocks in force and the titles of their tasks (the finished ones read only when needed).
  async function loadPlanner(from: string, to: string) {
    if (!zoneRead) {
      try {
        zone = (await invoke<PlannerAvailability>('planner_get_availability')).time_zone;
        zoneRead = true;
      } catch { /* The device's zone stands in. */ }
    }
    const start = zonedInstant(from, '00:00', zone);
    const end = zonedInstant(addDays(to, 1), '00:00', zone);
    const [listed, found, open] = await Promise.all([listCommitments(start, end), listBlocks(start, end), invoke<PlannerTask[]>('planner_list_open_tasks')]);
    const names: Record<string, string> = Object.fromEntries(open.map((task) => [task.id, task.title]));
    if (found.some((block) => !(block.task_id in names))) {
      for (const task of await finishedTasks()) names[task.id] = task.title;
    }
    return { commitments: listed, blocks: found, titles: names };
  }
  async function listBlocks(from: string, to: string): Promise<PlannerBlock[]> {
    const items: PlannerBlock[] = [];
    const query: PlannerBlockQuery = { from, to, limit: 500 };
    let cursor: string | null = null;
    do {
      const page: PlannerBlockPage = await invoke<PlannerBlockPage>('planner_list_blocks', { query: cursor ? { ...query, cursor } : query });
      items.push(...page.items);
      cursor = page.next_cursor;
    } while (cursor);
    return items;
  }
  async function finishedTasks(): Promise<PlannerTask[]> {
    const items: PlannerTask[] = [];
    let cursor: string | null = null;
    do {
      const query: PlannerTaskQuery = cursor ? { status: 'done', limit: 100, cursor } : { status: 'done', limit: 100 };
      const page: PlannerTaskPage = await invoke<PlannerTaskPage>('planner_list_tasks', { query });
      items.push(...page.items);
      cursor = page.next_cursor;
    } while (cursor);
    return items;
  }

  function openCommitment(commitment: PlannerCommitment | null) {
    feedback = '';
    error = '';
    commitmentDialog = { commitment, date: selected };
  }
  async function commitmentClosed(outcome: CommitmentOutcome | null) {
    commitmentDialog = null;
    if (!outcome) return;
    feedback = outcome.feedback ?? '';
    // A new or moved one-time appointment takes the selection with it, so it stays in view.
    if (outcome.date) selected = outcome.date;
    await load();
    // Set after the read, which clears an earlier error.
    error = outcome.error ?? '';
    // An appointment that moved away or was deleted took its row, and the focus, with it.
    await tick();
    if (!document.activeElement || document.activeElement === document.body) document.getElementById('calendar-commitment-add')?.focus();
  }
  async function closeCapture() {
    capturing = false;
    await tick();
    document.getElementById('calendar-capture')?.focus();
  }
  // "오후 2:00–3:30" on the day the entry starts; a later day of a long one names its start day too.
  function timedTime(entry: Timed, day: string): string {
    const time = blockTime(entry.start, entry.end, zone, clock.format);
    return time.date === day ? time.time : `${Number(time.date.slice(5, 7))}월 ${Number(time.date.slice(8, 10))}일부터`;
  }
  function commitmentMeta(commitment: PlannerCommitment): string {
    const repeat = repeatLabel(commitment.rrule, zonedParts(Date.parse(commitment.start_at), commitment.time_zone).date);
    return [kindWord(commitment), commitment.location ?? '', repeat, commitment.source === 'google' ? 'Google 캘린더 · 읽기 전용' : ''].filter(Boolean).join(' · ');
  }
  // A class or an exam (DECISIONS D38) says so wherever the calendar lists it.
  function kindWord(commitment: PlannerCommitment): string {
    return commitment.kind === 'class' ? '수업' : commitment.kind === 'exam' ? '시험' : '약속';
  }
  // As 오늘의 블록 words it: a planned block by the clock, the others by what happened to them.
  function blockMeta(block: PlannerBlock): string {
    const state = block.status === 'done' ? '완료' : block.status === 'skipped' ? '건너뜀' : block.status !== 'planned' ? '바뀜'
      : Date.parse(block.end_at) <= now ? '시간 지남' : Date.parse(block.start_at) <= now ? '지금' : '예정';
    const length = durationLabel(Math.round((Date.parse(block.end_at) - Date.parse(block.start_at)) / 60_000));
    return `블록 · ${state} · ${length}${block.locked ? ' · 잠금' : ''}`;
  }

  async function setAllDeadlines(enabled: boolean) {
    busy = true;
    try {
      await invoke('calendar_set_all_deadlines', { enabled });
      feedback = enabled ? '모든 공지의 마감을 표시합니다.' : '저장한 공지의 날짜만 표시합니다.';
      await load();
    } catch (reason) {
      error = archiveError(reason);
    } finally {
      busy = false;
    }
  }

  // Every todo not done and the open eClass deadlines, whatever the shown month; the backend applies both rules.
  async function exportCalendar() {
    if (busy) return;
    if (phone) return exportOnPhone();
    error = '';
    feedback = '';
    let destination: string | null;
    try {
      destination = await save({
        title: '캘린더 파일 내보내기',
        defaultPath: 'Rhythm-calendar.ics',
        filters: [{ name: 'iCalendar', extensions: ['ics'] }],
      });
    } catch (reason) {
      error = `${archiveError(reason)} 저장 대화상자를 열지 못했습니다.`;
      return;
    }
    if (!destination) return;
    busy = true;
    try {
      const result = await invoke<CalendarExport>('calendar_export', { destination });
      feedback = `${exported(result)}를 내보냈습니다. 내보낸 파일은 Rhythm이 관리하지 않으니, 바뀐 일정은 다시 내보내 주세요.`;
    } catch (reason) {
      error = archiveError(reason);
    } finally {
      busy = false;
    }
  }
  function exported(result: CalendarExport): string {
    const parts = [[result.todos, '할 일'], [result.deadlines, '마감'], [result.commitments, '약속'], [result.blocks, '블록']]
      .filter(([count]) => count).map(([count, name]) => `${name} ${count}개`);
    // "할 일 2개와 마감 1개", "할 일 2개, 약속 3개와 블록 4개": every part ends in 개, so 와 fits.
    return parts.length > 1 ? `${parts.slice(0, -1).join(', ')}와 ${parts[parts.length - 1]}` : parts[0] ?? '일정';
  }
  // The phone has no save dialog (PHASE6-PLAN §2.6): the file is written in the app's cache and
  // Android's document picker saves it where the person picks, the cache copy going either way.
  async function exportOnPhone() {
    error = '';
    feedback = '';
    busy = true;
    try {
      const destination = await exportTarget('Rhythm-calendar.ics');
      const result = await invoke<CalendarExport>('calendar_export', { destination });
      const saved = await exportFile(destination);
      feedback = saved.saved
        ? `${exported(result)}를 ${saved.name ? `‘${saved.name}’ 파일로 ` : ''}저장했습니다. 저장한 파일은 Rhythm이 관리하지 않으니, 바뀐 일정은 다시 내보내 주세요.`
        : '저장할 곳을 고르지 않아 캘린더 파일을 저장하지 않았습니다.';
    } catch (reason) {
      error = archiveError(reason);
    } finally {
      busy = false;
    }
  }

  function itemsOf(day: string) {
    return {
      todos: todos.filter((todo) => todo.day === day),
      tasks: tasks.filter((task) => task.due_at!.slice(0, 10) === day),
      dates: dates.filter((entry) => noticeDateOn(entry, day)),
      // Appointments and blocks by start; the month shows only the appointments.
      timed: timed.get(day) ?? [],
      // All-day rows of the academic calendar, on every day they cover.
      campus: campusRows.filter((row) => covers(row, day)),
      // The dormitory's menu week; only the day panel lists it, so a week does not fill seven cells.
      menus: menus.filter((menu) => covers(menu, day)),
      // The 학생식당's dishes, or that a day of a week read had none; the day panel alone, like the menu week.
      cafeteria: cafeteriaDay(day),
    };
  }
  function cafeteriaDay(day: string) {
    const menuDay = cafeteriaMenu?.on ? cafeteriaOf(cafeteriaMenu, day) : null;
    return menuDay && menuDay.state !== 'unread' ? menuDay : null;
  }
  let selectedItems = $derived(itemsOf(selected));
  let selectedEmpty = $derived(!selectedItems.todos.length && !selectedItems.tasks.length && !selectedItems.dates.length && !selectedItems.timed.length
    && !selectedItems.campus.length && !selectedItems.menus.length && !selectedItems.cafeteria);

  function label(day: string, withWeekday = true): string {
    const date = parse(day);
    return `${date.getMonth() + 1}월 ${date.getDate()}일${withWeekday ? ` ${weekdays[date.getDay()]}요일` : ''}`;
  }
  function cellLabel(day: string): string {
    const items = itemsOf(day);
    const open = items.todos.filter((todo) => !todo.done).length;
    const parts = [label(day)];
    if (day === today) parts.push('오늘');
    if (open) parts.push(`할 일 ${open}개`);
    if (items.tasks.length) parts.push(`마감 ${items.tasks.length}개`);
    for (const [kind, word] of [['class', '수업'], ['exam', '시험'], ['appointment', '약속']] as const) {
      const count = items.timed.filter((entry) => entry.commitment && (entry.commitment.kind ?? 'appointment') === kind).length;
      if (count) parts.push(`${word} ${count}개`);
    }
    if (items.campus.length) parts.push(`학사 일정 ${items.campus.length}개`);
    if (items.dates.length) parts.push(`공지 날짜 ${items.dates.length}개`);
    return parts.join(', ');
  }

  async function select(day: string, focus = false) {
    selected = day;
    editing = null;
    caution = null;
    if (!focus) return;
    await tick();
    grid?.querySelector<HTMLButtonElement>(`[data-day="${day}"]`)?.focus();
  }
  function navigateGrid(event: KeyboardEvent) {
    const step = ({ ArrowLeft: -1, ArrowRight: 1, ArrowUp: -7, ArrowDown: 7 } as Record<string, number>)[event.key];
    if (step) { event.preventDefault(); void select(shift(selected, step), true); return; }
    if (event.key === 'Home') { event.preventDefault(); void select(shift(selected, -parse(selected).getDay()), true); }
    if (event.key === 'End') { event.preventDefault(); void select(shift(selected, 6 - parse(selected).getDay()), true); }
    if (event.key === 'PageUp' || event.key === 'PageDown') {
      event.preventDefault();
      shiftMonth(event.key === 'PageUp' ? -1 : 1);
      void select(selected, true);
    }
  }

  function startAdd() {
    editing = '';
    caution = null;
    draft = { title: '', day: selected, time: null, memo: '', reminder_minutes: null };
  }
  async function startPrefill(request: TodoPrefill) {
    selected = request.todo.day;
    editing = '';
    caution = request.caution;
    draft = { reminder_minutes: null, ...request.todo };
    feedback = '';
    await tick();
    document.getElementById('calendar-todo-title')?.focus();
  }
  function cancel() {
    editing = null;
    caution = null;
  }
  function startEdit(todo: CalendarTodo) {
    editing = todo.id;
    caution = null;
    draft = { title: todo.title, day: todo.day, time: todo.time, memo: todo.memo, reminder_minutes: todo.reminder_minutes };
  }
  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy) return;
    busy = true;
    error = '';
    feedback = '';
    const todo = { ...draft };
    try {
      if (editing) await invoke<CalendarTodo>('calendar_update_todo', { id: editing, todo });
      else await invoke<CalendarTodo>('calendar_create_todo', { todo });
      feedback = editing ? '할 일을 고쳤습니다.' : '할 일을 추가했습니다.';
      editing = null;
      caution = null;
      // A moved todo jumps with the selection, so it stays in view.
      selected = todo.day;
      await load();
    } catch (reason) {
      error = archiveError(reason);
    } finally {
      busy = false;
    }
  }
  async function toggle(todo: CalendarTodo) {
    if (busy) return;
    busy = true;
    error = '';
    try {
      const updated = await invoke<CalendarTodo>('calendar_set_todo_done', { id: todo.id, done: !todo.done });
      todos = todos.map((item) => item.id === updated.id ? updated : item);
    } catch (reason) {
      error = archiveError(reason);
    } finally {
      busy = false;
    }
  }
  async function remove(todo: CalendarTodo) {
    if (busy) return;
    let confirmed = false;
    try { confirmed = await confirmAction(`'${todo.title}' 할 일을 삭제할까요?`, '삭제'); }
    catch { error = '확인 창을 열지 못해 삭제하지 않았습니다.'; return; }
    if (!confirmed) return;
    busy = true;
    error = '';
    feedback = '';
    try {
      await invoke('calendar_delete_todo', { id: todo.id });
      feedback = '할 일을 삭제했습니다.';
      await load();
    } catch (reason) {
      error = archiveError(reason);
    } finally {
      busy = false;
    }
  }
</script>

{#snippet switcher()}
  <div class="segmented" role="group" aria-label="캘린더 보기">
    <button type="button" id="calendar-view-month" class:selected={view !== 'term'} aria-pressed={view !== 'term'} onclick={() => void showView('month')}>달</button>
    <button type="button" id="calendar-view-term" class:selected={view === 'term'} aria-pressed={view === 'term'} onclick={() => void showView('term')}>학기</button>
  </div>
{/snippet}

{#snippet form()}
  <form class="todo-form" onsubmit={submit} transition:slide>
    {#if caution}<p class="ai-caution todo-caution" role="note">{caution}</p>{/if}
    <label class="todo-field todo-title-field"><span class="field-label">제목</span><input id={editing === '' ? 'calendar-todo-title' : undefined} bind:value={draft.title} maxlength="200" required placeholder="예: 장학금 서류 내기" /></label>
    <div class="todo-row">
      {#if editing || caution}<label class="todo-field"><span class="field-label">날짜</span><input type="date" bind:value={draft.day} required /></label>{/if}
      <div class="todo-field"><span class="field-label" aria-hidden="true">시간 (선택)</span><TimeField value={draft.time} label="시간 (선택)" optional onchange={setTime} /></div>
      <label class="todo-field"><span class="field-label">알림</span><select bind:value={draft.reminder_minutes}>
        <option value={null}>알림 없음</option>
        {#each reminders as [minutes, text]}<option value={minutes}>{text}</option>{/each}
      </select></label>
    </div>
    {#if draft.reminder_minutes !== null}<p class="footnote todo-reminder-note">{#if phone}알림·백그라운드에서 알림을 켜 두면 휴대폰에 미리 예약해 앱이 닫혀 있어도 보냅니다. 7일보다 먼 알림은 7일 안으로 들어온 뒤 앱이 열려 있을 때 예약합니다.{:else}Rhythm이 열려 있고 알림·백그라운드에서 알림을 켠 동안 보냅니다. 앱이 꺼져 있던 사이의 알림은 할 일 시간이 지나기 전이면 다음 실행 때 보냅니다.{/if}</p>{/if}
    <label class="todo-field"><span class="field-label">메모 (선택)</span><textarea bind:value={draft.memo} maxlength="2000" rows="2"></textarea></label>
    <div class="todo-actions">
      <button type="button" class="button secondary small" onclick={cancel}>취소</button>
      <button class="button small" disabled={busy || !draft.title.trim()}>{editing ? '저장' : '추가'}</button>
    </div>
  </form>
{/snippet}

<div class="calendar-view" aria-busy={loading} in:fade>
  {#if !desktop}<p class="footnote">데스크톱 앱에서 할 일을 만들고 저장할 수 있습니다.</p>{/if}
  {#if view === 'term' && termAvailable && semesterSettings}
    <TermOverview {desktop} bind:selected bind:point={week} settings={semesterSettings} {revision} {switcher} onmonth={(day) => void showMonth(day)}
      onsettings={(value) => semesterSettings = value} {onexamprep} {onsemester} />
  {:else}
  <section class="calendar-month" aria-labelledby="calendar-month-heading">
    <div class="calendar-toolbar">
      <h2 id="calendar-month-heading">{month.slice(0, 4)}년 {Number(month.slice(5, 7))}월</h2>
      <div class="calendar-nav">
        {#if termAvailable}{@render switcher()}{/if}
        <button class="icon-button" aria-label="이전 달" onclick={() => shiftMonth(-1)}><span class="flip"><Icon name="arrow" size={15} /></span></button>
        <button class="button secondary small" aria-label="오늘로 이동" onclick={() => void select(today, true)}>오늘</button>
        <button class="icon-button" aria-label="다음 달" onclick={() => shiftMonth(1)}><Icon name="arrow" size={15} /></button>
        {#if desktop}<button class="button secondary small" disabled={busy} title={planner ? '완료하지 않은 할 일, 남은 eClass 마감, 앞으로의 약속과 블록을 .ics 파일로 저장합니다.' : '완료하지 않은 할 일과 남은 eClass 마감을 .ics 파일로 저장합니다.'} onclick={() => void exportCalendar()}>내보내기</button>{/if}
      </div>
    </div>
    <div class="calendar-options">
      <label class="calendar-toggle"><input type="checkbox" checked={allDeadlines} disabled={busy || !desktop} onchange={(event) => void setAllDeadlines(event.currentTarget.checked)} />모든 공지의 마감 표시</label>
      <span class="footnote">{allDeadlines ? '저장한 공지의 날짜와 모든 공지의 마감을 표시합니다.' : '저장한 공지의 본문에서 찾은 날짜를 표시합니다.'} 찾은 날짜는 틀릴 수 있으니 원문에서 확인하세요.</span>
    </div>
    <div class="calendar-grid" role="grid" aria-labelledby="calendar-month-heading" bind:this={grid} tabindex="-1">
      <div class="calendar-row calendar-head" role="row">
        {#each weekdays as weekday}<span role="columnheader" class="calendar-weekday">{weekday}</span>{/each}
      </div>
      {#each weeks as week (week[0])}
        <div class="calendar-row" role="row">
          {#each week as day (day)}
            {@const items = itemsOf(day)}
            {@const entries = [
              ...items.tasks.map((task) => ({ kind: 'task', text: task.title, done: false })),
              ...items.timed.filter((entry) => entry.commitment).map((entry) => ({ kind: entry.commitment!.kind === 'exam' ? 'exam' : entry.commitment!.kind === 'class' ? 'class' : 'commitment', text: entry.commitment!.kind === 'exam' ? `시험 ${entry.title}` : entry.title, done: false })),
              ...items.todos.map((todo) => ({ kind: 'todo', text: todo.title, done: todo.done })),
              ...items.campus.map((row) => ({ kind: 'campus', text: row.title, done: false })),
              ...items.dates.map((entry) => ({ kind: 'notice', text: entry.title, done: false })),
            ]}
            <div role="gridcell" aria-selected={day === selected}>
              <button class="calendar-day" class:outside={day.slice(0, 7) !== month} class:is-today={day === today} class:selected={day === selected}
                data-day={day} tabindex={day === selected ? 0 : -1} aria-label={cellLabel(day)} onclick={() => void select(day)} onkeydown={navigateGrid}>
                <span class="day-number">{Number(day.slice(8, 10))}</span>
                {#if phone}
                  <span class="calendar-dots" aria-hidden="true">
                    {#each entries.slice(0, cellLimit) as entry}<span class={`calendar-dot dot-${entry.kind}`} class:done={entry.done}></span>{/each}
                    {#if entries.length > cellLimit}<span class="calendar-dots-more">+{entries.length - cellLimit}</span>{/if}
                  </span>
                {:else}
                <span class="calendar-entries" aria-hidden="true">
                  {#each entries.slice(0, cellLimit) as entry}<span class={`calendar-entry entry-${entry.kind}`} class:done={entry.done}>{entry.text}</span>{/each}
                  {#if entries.length > cellLimit}<span class="calendar-more">+{entries.length - cellLimit}</span>{/if}
                </span>
                {/if}
              </button>
            </div>
          {/each}
        </div>
      {/each}
    </div>
  </section>

  <section class="calendar-day-panel" aria-labelledby="calendar-day-heading">
    <div class="pane-heading">
      <h2 id="calendar-day-heading">{label(selected)}{#if selected === today}<span class="pane-note"> · 오늘</span>{/if}</h2>
      {#if desktop && editing === null}
        <div class="day-actions">
          {#if planner}<button class="button secondary small" id="calendar-commitment-add" onclick={() => openCommitment(null)}><Icon name="plus" size={15} />약속 추가</button>{/if}
          {#if planner && capture}<button class="button secondary small" id="calendar-capture" aria-expanded={capturing} aria-controls={capturing ? 'planner-capture-commitments-panel' : undefined}
            onclick={() => { if (capturing) void closeCapture(); else { feedback = ''; error = ''; capturing = true; } }}>말로 적기</button>{/if}
          <button class="button small" onclick={startAdd}><Icon name="plus" size={15} />할 일 추가</button>
        </div>
      {/if}
    </div>
    <p class="calendar-feedback" role="status" aria-live="polite">{feedback}</p>
    {#if error}<p class="archive-error" role="alert">{error}</p>{/if}
    {#if planner && plannerFailed}<p class="archive-error" role="alert">약속과 블록을 불러오지 못했습니다.<button class="text-button" disabled={loading} onclick={() => void load()}>다시 시도</button></p>{/if}
    {#if campus && campusFailed}<p class="archive-error" role="alert">학사 일정과 식단을 불러오지 못했습니다.<button class="text-button" disabled={loading} onclick={() => void load()}>다시 시도</button></p>{/if}
    {#if desktop && planner && capture && capturing}
      <PlannerCapture kind="commitments" {zone} locked={busy || editing !== null} onadded={() => void load()} onassistant={() => onassistant?.()} onclose={() => void closeCapture()} />
    {/if}
    {#if editing === ''}{@render form()}{/if}
    <ul class="day-events calendar-list" aria-label={`${label(selected, false)} 일정`}>
      {#each selectedItems.campus as row (row.id)}
        <li><div class="event event-campus">
          <span class="event-bar" aria-hidden="true"></span>
          <span class="event-title"><span class="ai-mark campus-mark">학사</span> {row.title}</span>
          <span class="event-meta">학사 일정{#if row.end_day !== row.start_day}{' · '}{spanLabel(row.start_day, row.end_day, selected)}{/if}</span>
        </div></li>
      {/each}
      {#each selectedItems.menus as menu (menu.document_id)}
        {@const target = `calendar-menu-${menu.document_id}`}
        <li><button class="event event-menu" id={target} onclick={() => onopen(menu.document_id, target)}>
          <span class="event-bar" aria-hidden="true"></span>
          <span class="event-title"><span class="ai-mark menu-mark">기숙사 식단</span> {spanLabel(menu.start_day, menu.end_day, selected)}</span>
          <span class="event-meta">글을 열어 식단표 보기</span>
        </button></li>
      {/each}
      {#if selectedItems.cafeteria}
        {@const menuDay = selectedItems.cafeteria}
        <li><div class="event event-cafeteria" id="calendar-cafeteria">
          <span class="event-bar" aria-hidden="true"></span>
          <span class="event-title"><span class="ai-mark campus-mark">학생식당</span> {menuDay.state === 'menu' ? '식단' : '식단 없음'}</span>
          {#if menuDay.state === 'menu'}
            <ul class="cafeteria-dishes">{#each menuDay.items as item, index (index)}<li>{#if item.corner}<span class="cafeteria-corner">{item.corner}</span>{' '}{/if}{dishLine(item.menu)}</li>{/each}</ul>
          {/if}
          <span class="event-meta">{cafeteriaMeta(menuDay.week, cafeteriaMenu?.last ?? null, clock.format)}</span>
        </div>{#if menuDay.state === 'menu' && menuDay.week.origin}<details class="cafeteria-origin"><summary>원산지·표시</summary><p>{menuDay.week.origin}</p></details>{/if}</li>
      {/if}
      {#each selectedItems.tasks as task (`${task.course_key}-${task.category}-${task.item_id}`)}
        <li class="calendar-source"><button class="event event-task" onclick={ontasks}>
          <span class="event-bar" aria-hidden="true"></span>
          <span class="event-title"><span class="ai-mark task-mark">마감{task.due_at!.length > 10 ? ` ${wallTime(task.due_at!.slice(11, 16), clock.format)}` : ''}</span> {task.title}</span>
          <span class="event-meta">{task.course_name} · 과제·마감에서 보기</span>
        </button>{#if desktop}<button class="text-button" disabled={busy || editing !== null} aria-label={`${task.title} 할 일로 추가`} onclick={() => void startPrefill(taskTodo({ ...task, due_at: task.due_at! }))}>할 일로 추가</button>{/if}</li>
      {/each}
      {#each selectedItems.timed as entry (entry.key)}
        {#if entry.commitment}
          {@const commitment = entry.commitment}
          <li><button class="event event-commitment" id={`calendar-${entry.key}`} disabled={editing !== null} onclick={() => openCommitment(commitment)}>
            <span class="event-bar" aria-hidden="true"></span>
            <span class="event-title"><span class="ai-mark commitment-mark">{timedTime(entry, selected)}</span> {entry.title}</span>
            <span class="event-meta">{commitmentMeta(commitment)}</span>
          </button></li>
        {:else if entry.block}
          {@const block = entry.block}
          <li><div class="event event-block" class:finished={block.status !== 'planned'}>
            <span class="event-bar" aria-hidden="true"></span>
            <span class="event-title"><span class="ai-mark block-mark">{timedTime(entry, selected)}</span> {entry.title}</span>
            <span class="event-meta">{blockMeta(block)}</span>
          </div></li>
        {/if}
      {/each}
      {#each selectedItems.todos as todo (todo.id)}
        <li class="todo" class:done={todo.done}>
          {#if editing === todo.id}{@render form()}
          {:else}
            <label class="todo-check"><input type="checkbox" checked={todo.done} disabled={busy || !desktop} onchange={() => void toggle(todo)} /><span class="sr-only">{todo.done ? '완료함' : '완료 표시'}</span></label>
            <div class="todo-body">
              <span class="todo-title">{#if todo.time}<span class="ai-mark todo-mark">{wallTime(todo.time, clock.format)}</span>{' '}{/if}{todo.title}</span>
              {#if todo.reminder_minutes !== null}<span class="todo-reminder"><Icon name="bell" size={12} />알림 {reminderLabel(todo)}</span>{/if}
              {#if todo.memo}<span class="todo-memo">{todo.memo}</span>{/if}
            </div>
            <div class="todo-buttons">
              {#if todo.document_id !== null}<button class="text-button" id={`calendar-todo-${todo.id}`} disabled={editing !== null} onclick={() => onopen(todo.document_id!, `calendar-todo-${todo.id}`)} aria-label={`${todo.title} 원문 보기`}>원문</button>{/if}
              <button class="text-button" disabled={busy || editing !== null} onclick={() => startEdit(todo)} aria-label={`${todo.title} 수정`}>수정</button>
              <button class="text-button danger" disabled={busy || editing !== null} onclick={() => void remove(todo)} aria-label={`${todo.title} 삭제`}>삭제</button>
            </div>
          {/if}
        </li>
      {/each}
      {#each selectedItems.dates as entry (`${entry.document_id}-${entry.ordinal}`)}
        {@const target = `calendar-notice-${entry.document_id}-${entry.ordinal}`}
        <li class="calendar-source"><button class="event event-notice" id={target} onclick={() => onopen(entry.document_id, target)}>
          <span class="event-bar" aria-hidden="true"></span>
          <span class="event-title"><span class="ai-mark notice-mark">{noticeDateMark(entry, clock.format)}</span> {entry.title}</span>
          <span class="event-meta">{noticeDateMeta(entry, clock.format)}</span>
        </button>{#if desktop}<button class="text-button" disabled={busy || editing !== null} aria-label={`${entry.title} ${entry.label || noticeDateMark(entry, clock.format)} 할 일로 추가`} onclick={() => void startPrefill(noticeDateTodo(entry))}>할 일로 추가</button>{/if}</li>
      {/each}
      {#if selectedEmpty && editing !== ''}<li class="day-empty">일정 없음</li>{/if}
    </ul>
  </section>
  {/if}
  {#if commitmentDialog}<CommitmentDialog commitment={commitmentDialog.commitment} date={commitmentDialog.date} {zone} {semester} onclose={(outcome) => void commitmentClosed(outcome)} />{/if}
</div>

<style>
  .calendar-view { display: grid; grid-template-columns: minmax(0, 1fr) minmax(260px, 340px); gap: 24px; align-items: start; }
  .calendar-toolbar { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; margin-bottom: 10px; }
  .calendar-toolbar h2 { font-size: 17px; font-weight: 650; }
  .calendar-nav { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; }
  .calendar-options { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 12px; margin-bottom: 10px; }
  .calendar-toggle { display: inline-flex; align-items: center; gap: 6px; font-size: 12.5px; }
  .flip { display: grid; transform: scaleX(-1); }
  .calendar-grid { border: 1px solid var(--line); border-radius: 8px; overflow: hidden; }
  .calendar-row { display: grid; grid-template-columns: repeat(7, minmax(0, 1fr)); }
  .calendar-row + .calendar-row { border-top: 1px solid var(--line); }
  .calendar-weekday { padding: 6px 8px; font-size: 11px; font-weight: 600; color: var(--secondary); }
  .calendar-row > [role=gridcell] + [role=gridcell] { border-left: 1px solid var(--line); }
  .calendar-day { width: 100%; height: 100%; min-height: 92px; display: flex; flex-direction: column; gap: 3px; padding: 4px 5px 6px; border: 0; background: transparent; text-align: left; color: var(--text); }
  .calendar-day:hover { background: var(--hover); }
  .calendar-day.selected { background: var(--soft); }
  .calendar-day.outside .day-number, .calendar-day.outside .calendar-entries { opacity: .45; }
  .calendar-day .day-number { width: 24px; height: 24px; font-size: 13px; }
  .calendar-day.is-today .day-number { background: var(--accent-fill); color: var(--accent-text); }
  .calendar-entries { display: grid; gap: 2px; min-width: 0; width: 100%; }
  .calendar-entry { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; padding: 0 4px; border-left: 2px solid var(--family-other); font-size: 11px; line-height: 16px; }
  .entry-task { border-left-color: var(--accent); }
  .entry-todo { border-left-color: var(--text-2); }
  .entry-notice { border-left-style: dashed; border-left-color: var(--muted); color: var(--secondary); }
  /* Appointments are fixed times the user keeps: the strongest neutral, apart from the accent of deadlines. */
  .entry-commitment, .entry-class { border-left-color: var(--text); }
  .entry-exam { border-left-color: var(--danger); font-weight: 600; }
  /* The school's academic calendar: all-day facts, set apart from the user's own entries by a secondary edge and text. */
  .entry-campus { border-left-color: var(--secondary); color: var(--secondary); }
  .event-commitment .event-bar { background: var(--text); }
  .event-block .event-bar { background: var(--accent); }
  .ai-mark.block-mark { border-color: transparent; background: var(--soft); color: var(--accent); font-variant-numeric: tabular-nums; }
  .ai-mark.commitment-mark { font-variant-numeric: tabular-nums; }
  .event-block.finished .event-bar { background: var(--line-strong); }
  .event-block.finished .event-title { color: var(--muted); }
  .event-block.finished .ai-mark.block-mark { color: var(--secondary); }
  .event-block:hover { background: transparent; }
  .calendar-entry.done { text-decoration: line-through; color: var(--muted); }
  .calendar-more { padding: 0 4px; font-size: 11px; color: var(--secondary); }
  .calendar-day-panel { position: sticky; top: 16px; display: grid; gap: 8px; }
  .calendar-day-panel .pane-heading { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; }
  .day-actions { display: flex; flex-wrap: wrap; gap: 6px; }
  .calendar-day-panel h2 { font-size: 15px; font-weight: 650; }
  .calendar-feedback { font-size: 12px; color: var(--secondary); }
  .calendar-feedback:empty { display: none; }
  .todo { display: grid; grid-template-columns: auto minmax(0, 1fr) auto; gap: 8px; align-items: start; padding: 6px; border-radius: 6px; }
  .todo:hover { background: var(--hover); }
  .todo:has(.todo-form) { display: block; }
  .todo-check { padding-top: 2px; }
  .todo-body { display: grid; gap: 2px; min-width: 0; }
  .todo-title { font-size: 12.5px; font-weight: 550; line-height: 1.4; overflow-wrap: anywhere; }
  .todo.done .todo-title { text-decoration: line-through; color: var(--muted); }
  .todo-memo { font-size: 11.5px; color: var(--secondary); white-space: pre-wrap; overflow-wrap: anywhere; }
  .todo-reminder { display: inline-flex; align-items: center; gap: 3px; font-size: 11px; color: var(--secondary); }
  .todo-field select { font: inherit; font-size: 13px; color: var(--text); background: var(--field); border: 1px solid var(--line-strong); border-radius: 6px; padding: 4px 8px; }
  .todo-reminder-note { margin: 0; }
  .todo-buttons { display: flex; gap: 2px; }
  .text-button.danger { color: var(--danger); }
  .todo-form { display: grid; gap: 8px; padding: 10px; border: 1px solid var(--line); border-radius: 8px; background: var(--surface); }
  .todo-row { display: flex; gap: 8px; flex-wrap: wrap; }
  .todo-field .field-label { margin-bottom: 4px; color: var(--secondary); }
  .todo-field input { width: 100%; min-width: 0; font: inherit; font-size: 13px; color: var(--text); background: var(--field); border: 1px solid var(--line-strong); border-radius: 6px; padding: 4px 8px; }
  .todo-field textarea { min-height: 52px; padding: 6px 8px; }
  .todo-actions { display: flex; justify-content: flex-end; gap: 6px; }
  .todo-caution { margin: 0; font-size: 11.5px; }
  .calendar-source { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: 4px; align-items: start; }
  .calendar-source > .text-button { margin-top: 6px; white-space: nowrap; }
  @media (max-width: 1000px) {
    .calendar-view { grid-template-columns: minmax(0, 1fr); }
    .calendar-day-panel { position: static; }
    .calendar-day { min-height: 64px; }
  }
  /* The phone (PHASE6-PLAN §2.1), at any width: the month's grid on top, each day its number over a
     dot per entry in the colour of its edge on the desktop (hollow for a date found in a notice, the
     line's colour for a todo done), and the chosen day's list under it. Text two steps up, controls
     and rows a thumb's size, a todo's buttons on a line under it as on 할 일. */
  :global(:root[data-form=phone]) .calendar-view { grid-template-columns: minmax(0, 1fr); gap: 20px; }
  :global(:root[data-form=phone]) .calendar-toolbar h2 { font-size: 19px; }
  :global(:root[data-form=phone]) .calendar-nav { gap: 4px; }
  :global(:root[data-form=phone]) .calendar-nav .icon-button { width: 44px; height: 44px; }
  :global(:root[data-form=phone]) .calendar-nav .button { min-height: 44px; }
  /* 달 | 학기 keeps its own width (the narrow rule stretches a segmented control across the row). */
  :global(:root[data-form=phone]) .segmented { width: auto; }
  :global(:root[data-form=phone]) .segmented button { min-width: 56px; min-height: 44px; font-size: 15px; }
  :global(:root[data-form=phone]) .calendar-options { margin-bottom: 12px; }
  :global(:root[data-form=phone]) .calendar-toggle { min-height: 44px; gap: 10px; font-size: 15px; }
  :global(:root[data-form=phone]) .calendar-toggle input { width: 20px; height: 20px; margin: 0; }
  :global(:root[data-form=phone]) .calendar-options .footnote { margin: 0; font-size: 13px; }
  :global(:root[data-form=phone]) .calendar-weekday { padding: 8px 0; text-align: center; font-size: 13px; }
  :global(:root[data-form=phone]) .calendar-day { min-height: 52px; align-items: center; gap: 4px; padding: 6px 2px; }
  :global(:root[data-form=phone]) .calendar-day:not(.selected):hover { background: transparent; }
  :global(:root[data-form=phone]) .calendar-day .day-number { width: 30px; height: 30px; font-size: 15px; }
  :global(:root[data-form=phone]) .calendar-dots { display: flex; align-items: center; justify-content: center; gap: 3px; height: 8px; }
  :global(:root[data-form=phone]) .calendar-day.outside .calendar-dots { opacity: .45; }
  :global(:root[data-form=phone]) .calendar-dot { flex: none; width: 6px; height: 6px; border-radius: 50%; background: var(--family-other); }
  :global(:root[data-form=phone]) .dot-task { background: var(--accent); }
  :global(:root[data-form=phone]) .dot-todo { background: var(--text-2); }
  :global(:root[data-form=phone]) :is(.dot-commitment, .dot-class) { background: var(--text); }
  :global(:root[data-form=phone]) .dot-exam { background: var(--danger); }
  :global(:root[data-form=phone]) .dot-campus { background: var(--secondary); }
  :global(:root[data-form=phone]) .dot-notice { background: transparent; box-shadow: inset 0 0 0 1.5px var(--muted); }
  :global(:root[data-form=phone]) .calendar-dot.done { background: var(--line-strong); box-shadow: none; }
  :global(:root[data-form=phone]) .calendar-dots-more { font-size: 11px; line-height: 8px; color: var(--secondary); font-variant-numeric: tabular-nums; }
  :global(:root[data-form=phone]) .calendar-day-panel { position: static; gap: 10px; }
  :global(:root[data-form=phone]) .calendar-day-panel h2 { font-size: 17px; }
  :global(:root[data-form=phone]) .day-actions { width: 100%; }
  :global(:root[data-form=phone]) .day-actions .button { flex: 1 1 auto; justify-content: center; min-height: 44px; }
  :global(:root[data-form=phone]) .calendar-feedback { font-size: 14px; }
  :global(:root[data-form=phone]) .archive-error .text-button { min-height: 44px; }
  :global(:root[data-form=phone]) .calendar-list .event { min-height: 44px; align-content: center; padding-block: 7px; }
  :global(:root[data-form=phone]) .calendar-list .event-title { font-size: 15px; }
  :global(:root[data-form=phone]) .calendar-list .event-meta { font-size: 13px; }
  :global(:root[data-form=phone]) .calendar-list .ai-mark { font-size: 13px; line-height: 18px; }
  :global(:root[data-form=phone]) .calendar-source { align-items: center; }
  :global(:root[data-form=phone]) .calendar-source > .text-button { min-height: 44px; margin-top: 0; padding-inline: 8px; }
  :global(:root[data-form=phone]) .cafeteria-dishes { font-size: 14px; }
  :global(:root[data-form=phone]) .cafeteria-origin { font-size: 13px; }
  :global(:root[data-form=phone]) .cafeteria-origin summary { display: flex; align-items: center; min-height: 44px; }
  :global(:root[data-form=phone]) .day-empty { height: 44px; font-size: 14px; }
  :global(:root[data-form=phone]) .todo { grid-template-columns: 44px minmax(0, 1fr); gap: 0 6px; padding: 2px 0; }
  :global(:root[data-form=phone]) .todo:hover { background: transparent; }
  :global(:root[data-form=phone]) .todo-check { display: grid; place-items: center; width: 44px; height: 44px; padding: 0; }
  :global(:root[data-form=phone]) .todo-check input { width: 20px; height: 20px; margin: 0; }
  :global(:root[data-form=phone]) .todo-body { gap: 4px; padding-top: 10px; }
  :global(:root[data-form=phone]) .todo-title { font-size: 16px; }
  :global(:root[data-form=phone]) .todo-reminder { font-size: 13px; }
  :global(:root[data-form=phone]) .todo-memo { font-size: 14px; }
  :global(:root[data-form=phone]) .todo-buttons { grid-column: 2; gap: 0; margin-left: -12px; }
  :global(:root[data-form=phone]) .todo-buttons .text-button { min-height: 44px; padding: 0 12px; }
  :global(:root[data-form=phone]) .todo-form { gap: 10px; padding: 14px 12px; }
  :global(:root[data-form=phone]) .todo-row { display: grid; gap: 10px; }
  :global(:root[data-form=phone]) .todo-form :global(:is(input:not([type=checkbox]), select, textarea)) { min-height: 44px; font-size: 16px; }
  :global(:root[data-form=phone]) .todo-form :global(.segmented button) { min-height: 40px; padding-inline: 16px; font-size: 15px; }
  :global(:root[data-form=phone]) .todo-field .field-label { font-size: 14px; }
  :global(:root[data-form=phone]) .todo-caution { font-size: 14px; }
  :global(:root[data-form=phone]) .todo-reminder-note { font-size: 13px; }
  :global(:root[data-form=phone]) .todo-actions .button { flex: 1; min-height: 44px; font-size: 16px; }
</style>
