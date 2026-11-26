import { invoke } from '@tauri-apps/api/core';
import type { PlannerBlockConflict, ClockFormat, CybercampusTask, DocumentItem, ItemDeadline, NoticeDate, PlannerAvailabilityRule, PlannerCommitmentPage, PlannerCommitmentQuery, PlannerListedCommitment, PlannerCodedItem, PlannerCodeParams, PlannerError, PlannerErrorCode, PlannerEstimationFeedback, PlannerEstimationItem, PlannerHorizon, PlannerIssue, PlannerPolicy, PlannerReasonChip, PlannerReminderMinutes, PlannerReviewOutcome, PlannerRiskReason, PlannerStepKind, PlannerTask, PlannerTaskEstimateInput, PlannerTaskOrigin, PlannerToday, PlannerViolation } from './types';
import { archiveError, kstInstant, wallTime } from './archive-format';

// Shared helpers of the planner's screens. Planner commands reject with
// `{ code, message, issues }` (src-tauri/src/planner/error.rs) whose message is
// already Korean; a failure before the planner (the IPC bridge, a lock) can
// still arrive as a plain string.

function plannerFailure(reason: unknown): PlannerError | null {
  if (typeof reason !== 'object' || reason === null) return null;
  const { code, message } = reason as Partial<PlannerError>;
  return typeof code === 'string' && typeof message === 'string' ? reason as PlannerError : null;
}

/** The Korean message to show for a failed planner command. */
export function plannerError(reason: unknown): string {
  const failure = plannerFailure(reason);
  if (failure) return /[가-힣]/.test(failure.message) ? failure.message : '작업을 완료하지 못했습니다. 다시 시도해 주세요.';
  return archiveError(reason);
}

/** The `ProblemCode` name of a failed planner command, or null for a failure outside the planner. */
export function plannerErrorCode(reason: unknown): PlannerErrorCode | null {
  return plannerFailure(reason)?.code ?? null;
}

/** The fields a failed planner command names, each with its Korean message; none for a failure outside the planner. */
export function plannerIssues(reason: unknown): PlannerIssue[] {
  return plannerFailure(reason)?.issues ?? [];
}

/** The row or the hours changed since they were read: the screen reads them again. */
export function isStale(reason: unknown): boolean {
  const code = plannerErrorCode(reason);
  return code === 'version_conflict' || code === 'availability_changed';
}

/** ISO weekdays, Monday first, as the planner numbers them. */
export const weekdays: { iso: number; label: string }[] = [
  { iso: 1, label: '월요일' }, { iso: 2, label: '화요일' }, { iso: 3, label: '수요일' }, { iso: 4, label: '목요일' },
  { iso: 5, label: '금요일' }, { iso: 6, label: '토요일' }, { iso: 7, label: '일요일' },
];

/** Minutes since midnight of a wall-clock `HH:MM` (`24:00` is 1440). */
export function minutesOf(value: string): number {
  return Number(value.slice(0, 2)) * 60 + Number(value.slice(3, 5));
}

/** The wall-clock `HH:MM` of minutes since midnight (1440 is `24:00`). */
export function clockOf(minutes: number): string {
  return `${String(Math.floor(minutes / 60)).padStart(2, '0')}:${String(minutes % 60).padStart(2, '0')}`;
}

/** A window's wall-clock time in the clock format; `24:00`, the end of the day, reads "밤 12:00" in 12-hour time. */
export function windowTime(value: string, format: ClockFormat): string {
  return value === '24:00' && format === '12h' ? '밤 12:00' : wallTime(value, format);
}

/** "오전 9:00–오후 12:00" for a weekly window. */
export function windowRange(rule: Pick<PlannerAvailabilityRule, 'start_local' | 'end_local'>, format: ClockFormat): string {
  return `${windowTime(rule.start_local, format)}–${windowTime(rule.end_local, format)}`;
}

/** "4시간", "1시간 30분" or "45분". */
export function durationLabel(minutes: number): string {
  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;
  if (!hours) return `${rest}분`;
  return rest ? `${hours}시간 ${rest}분` : `${hours}시간`;
}


/** This device's IANA zone, which a new profile gives the planner owner. */
export function systemZone(): string {
  return Intl.DateTimeFormat().resolvedOptions().timeZone || 'Asia/Seoul';
}

const zoneFormats = new Map<string, Intl.DateTimeFormat>();

/** The wall-clock date (`YYYY-MM-DD`) and time (`HH:MM`) of an instant in `zone`. */
export function zonedParts(instant: number, zone: string): { date: string; time: string } {
  let format = zoneFormats.get(zone);
  if (!format) {
    format = new Intl.DateTimeFormat('en-US', { timeZone: zone, year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', hourCycle: 'h23' });
    zoneFormats.set(zone, format);
  }
  const parts = Object.fromEntries(format.formatToParts(new Date(instant)).map((part) => [part.type, part.value]));
  return { date: `${parts.year}-${parts.month}-${parts.day}`, time: `${parts.hour === '24' ? '00' : parts.hour}:${parts.minute}` };
}

function wallMinutes(date: string, time: string): number {
  return Date.UTC(Number(date.slice(0, 4)), Number(date.slice(5, 7)) - 1, Number(date.slice(8, 10)), Number(time.slice(0, 2)), Number(time.slice(3, 5)));
}

/** The RFC 3339 UTC instant of a wall-clock date and time in `zone`; a time skipped by a DST change reads with the later offset. */
export function zonedInstant(date: string, time: string, zone: string): string {
  const wall = wallMinutes(date, time);
  const offset = (instant: number) => {
    const parts = zonedParts(instant, zone);
    return wallMinutes(parts.date, parts.time) - instant;
  };
  const first = wall - offset(wall);
  const second = wall - offset(first);
  return new Date(second === first ? first : Math.max(first, second)).toISOString();
}

/** `YYYY-MM-DD` moved by whole days. */
export function addDays(date: string, days: number): string {
  return new Date(Date.UTC(Number(date.slice(0, 4)), Number(date.slice(5, 7)) - 1, Number(date.slice(8, 10)) + days)).toISOString().slice(0, 10);
}

/** A task's due in the owner's zone: its day, and its time unless it is due all day. */
export function taskDue(task: Pick<PlannerTask, 'due_at' | 'due_all_day' | 'due_date'>, zone: string): { date: string; time: string | null } | null {
  if (task.due_at === null) return null;
  if (task.due_all_day && task.due_date) return { date: task.due_date, time: null };
  return zonedParts(Date.parse(task.due_at), zone);
}

/** The reminders a due allows (storage/calendar); one without a time counts from 09:00. */
export function reminderChoices(timed: boolean, format: ClockFormat): [PlannerReminderMinutes, string][] {
  return timed
    ? [[0, '제시간'], [10, '10분 전'], [30, '30분 전'], [60, '1시간 전'], [1440, '하루 전']]
    : [[0, `당일 ${wallTime('09:00', format)}`], [1440, `전날 ${wallTime('09:00', format)}`]];
}

/** "30분 전", or "전날 오전 9:00" for a due without a time; '' for none. */
export function reminderLabel(minutes: PlannerReminderMinutes | null, timed: boolean, format: ClockFormat): string {
  return reminderChoices(timed, format).find(([value]) => value === minutes)?.[1] ?? '';
}

/** A task's priority, 1 (highest) to 4, worded as 계획 세우기 asks for it; a new task gets 2. */
export const priorities: [number, string][] = [[1, '가장 높음'], [2, '높음'], [3, '보통'], [4, '낮음']];
export const DEFAULT_PRIORITY = 2;

/** The session a splittable task without its own gets when it is planned (planning::session_bounds). */
export const DEFAULT_SESSION: import('./types').PlannerSession = { min_minutes: 30, max_minutes: 90 };

/**
 * A folder's name on screen. The Inbox, where a task without a folder goes, is
 * created titled Inbox; until the user renames it the screen calls it 기본 폴더,
 * as the backend's refusal to archive it does.
 */
export function folderName(folder: Pick<import('./types').PlannerProject, 'kind' | 'title'>): string {
  return folder.kind === 'inbox' && folder.title === 'Inbox' ? '기본 폴더' : folder.title;
}


// ---- 계획 세우기 (PlanFlow.svelte) ----

/**
 * What a 계획 세우기 opens with: the title and due it fills in and the item it
 * was made from, which every task it approves keeps. A due is `due_at` (an
 * instant) or `due_date` (a whole day in the owner's zone), not both.
 * With `goal` it schedules a goal whose tasks already exist (일정 잡기 on the
 * 할 일 page): it opens at 일정안 for the goal and its open tasks. With `task`
 * it schedules that one task, which has an estimate, the same way (a 할 일
 * row's 계획하기, DECISIONS D28): `tasks` is the task first, then the open
 * tasks it waits for, directly or not, which the plan takes in as well.
 * With `notice_id` (a notice's own 계획 세우기: its reader's header or its 기회
 * row) the AI 도우미 may read that notice first and fill the fields it read
 * (공지에서 요건 읽기, PHASE4-PLAN §2.6); a date row keeps the date it names.
 */
export interface PlanRequest {
  title: string;
  due_at?: string;
  due_date?: string;
  origin?: PlannerTaskOrigin;
  notice_id?: number;
  goal?: { id: string; title: string; tasks: PlannerTask[] };
  task?: { id: string; title: string; tasks: PlannerTask[] };
}

// An intake title holds 200 characters, counted as Rust counts them.
function planTitle(text: string): string {
  const characters = [...text.trim()];
  return characters.length > 200 ? `${characters.slice(0, 199).join('')}…` : characters.join('');
}

/** A plan for an eClass task: its title and its due, which is Korean time. */
export function cybercampusPlan(task: CybercampusTask): PlanRequest {
  const request: PlanRequest = { title: planTitle(task.title), origin: { kind: 'cybercampus', reference: [task.course_key, task.category, task.item_id] } };
  if (task.due_at?.length === 10) request.due_date = task.due_at;
  else if (task.due_at) request.due_at = new Date(kstInstant(task.due_at)).toISOString();
  return request;
}

const noticeDateKinds: Record<NoticeDate['kind'], string> = { deadline: '마감', start: '시작', date: '일정' };

// The day and time a notice date ends (Korean time); "밤 12시" is the whole day.
function noticeDateEnd(date: NoticeDate): { day: string; time: string | null } {
  const day = date.end_day ?? date.day;
  const time = date.end_day ? date.end_time : date.time;
  return { day, time: time && time < '24:00' ? time : null };
}

// When a notice date is over: its time, or the end of its day.
function noticeDateInstant(date: NoticeDate): number {
  const end = noticeDateEnd(date);
  return Date.parse(end.time ? zonedInstant(end.day, end.time, 'Asia/Seoul') : zonedInstant(addDays(end.day, 1), '00:00', 'Asia/Seoul'));
}

/** A plan from a notice, due at one of its dates (the last day of a span), named like its todo unless a title is given. */
export function noticePlan(notice: Pick<DocumentItem, 'source_id' | 'external_id' | 'title'>, date: NoticeDate | null, title?: string): PlanRequest {
  const request: PlanRequest = {
    title: planTitle(title ?? (date ? `${date.label || noticeDateKinds[date.kind]} · ${date.title}` : notice.title)),
    origin: { kind: 'notice', reference: [notice.source_id, notice.external_id] },
  };
  if (date) {
    const end = noticeDateEnd(date);
    if (end.time) request.due_at = zonedInstant(end.day, end.time, 'Asia/Seoul');
    else request.due_date = end.day;
  }
  return request;
}

/** A notice's own 계획 세우기, due at `date`: the AI 도우미 may read the notice first. */
export function noticeOwnPlan(notice: Pick<DocumentItem, 'id' | 'source_id' | 'external_id' | 'title'>, date: NoticeDate | null): PlanRequest {
  return { ...noticePlan(notice, date, notice.title), notice_id: notice.id };
}

/** A 기회 row's 계획 세우기: the notice's own, due at the deadline the row shows while it is still open. */
export function opportunityPlan(notice: Pick<DocumentItem, 'id' | 'source_id' | 'external_id' | 'title'>, deadline: ItemDeadline | null): PlanRequest {
  const open = deadline && !deadline.closed
    ? { document_id: notice.id, ordinal: 0, title: notice.title, day: deadline.day, time: deadline.time, end_day: null, end_time: null, label: '', kind: 'deadline' as const }
    : null;
  return noticeOwnPlan(notice, open);
}

/** A notice's nearest deadline still ahead of `now`, or null. */
export function nextNoticeDeadline(dates: NoticeDate[], now: number): NoticeDate | null {
  return dates.filter((date) => date.kind === 'deadline' && noticeDateInstant(date) > now)
    .reduce<NoticeDate | null>((nearest, date) => !nearest || noticeDateInstant(date) < noticeDateInstant(nearest) ? date : nearest, null);
}


// ---- 일정안 (PlanCandidates.svelte) ----

/** The three ways a plan lays the work out, by policy: the name and what it does. */
export const policies: Record<PlannerPolicy, { label: string; summary: string }> = {
  front_loaded: { label: '앞당겨 끝내기', summary: '되도록 일찍 끝내 마감까지 여유를 넉넉히 둡니다.' },
  balanced: { label: '고르게 나누기', summary: '날마다 비슷한 만큼씩 나눠 합니다.' },
  focus_blocked: { label: '집중 시간 묶기', summary: '길게 이어지는 집중 시간을 만들고 할 일 사이를 덜 오갑니다.' },
};

const MINUTE = 60_000;
const DAY = 1_440 * MINUTE;

/** "2일 3시간" past a day, otherwise like durationLabel. */
export function spanLabel(minutes: number): string {
  if (minutes < 1_440) return durationLabel(minutes);
  const days = Math.floor(minutes / 1_440);
  const hours = Math.floor((minutes % 1_440) / 60);
  return hours ? `${days}일 ${hours}시간` : `${days}일`;
}

/**
 * What a 계획 세우기 plans its goal over (PHASE2-PLAN §2.8): from `now` rounded
 * up to five minutes until the latest due of its tasks, or for 14 days when
 * none has a due still ahead; never more than 366 days.
 */
export function planHorizon(dues: (string | null)[], now: number): PlannerHorizon {
  const start = Math.ceil(now / (5 * MINUTE)) * 5 * MINUTE;
  const due = Math.max(-Infinity, ...dues.map((value) => value ? Math.floor(Date.parse(value) / MINUTE) * MINUTE : -Infinity));
  const end = Math.min(due > start ? due : start + 14 * DAY, start + 366 * DAY);
  return { start: new Date(start).toISOString(), end: new Date(end).toISOString() };
}

const weekdayNames = '일월화수목금토';

/** "11월 25일 (수)" for a local `YYYY-MM-DD`. */
export function dayLabel(date: string): string {
  const day = new Date(`${date}T00:00:00Z`);
  return `${day.getUTCMonth() + 1}월 ${day.getUTCDate()}일 (${weekdayNames[day.getUTCDay()]})`;
}

/** "11월 30일 (월) 오후 11:59": an instant in `zone`, in the clock format. */
export function instantLabel(instant: string, zone: string, format: ClockFormat): string {
  const { date, time } = zonedParts(Date.parse(instant), zone);
  return `${dayLabel(date)} ${wallTime(time, format)}`;
}

/**
 * The local day a block starts on and its times, "오전 9:00–10:30". An end at
 * the next midnight reads "밤 12:00" (`24:00`); one later names its day.
 */
export function blockTime(start: string, end: string, zone: string, format: ClockFormat): { date: string; time: string } {
  const from = zonedParts(Date.parse(start), zone);
  const to = zonedParts(Date.parse(end), zone);
  const begin = wallTime(from.time, format);
  let until = to.date === from.date ? wallTime(to.time, format)
    : to.date === addDays(from.date, 1) && to.time === '00:00' ? windowTime('24:00', format)
    : `${dayLabel(to.date)} ${wallTime(to.time, format)}`;
  // "오전 9:00–10:30": the half of the day is said once.
  if (format === '12h' && to.date === from.date && until.slice(0, 3) === begin.slice(0, 3)) until = until.slice(3);
  return { date: from.date, time: `${begin}–${until}` };
}

/** How plan wording names things: the plan's zone, the clock format and the titles of the tasks the screen holds. */
export interface PlanWords {
  zone: string;
  format: ClockFormat;
  title: (taskId: string) => string | undefined;
}

// Reads a coded item's parameters; any missing or ill-typed one makes the line unreadable.
function paramReader(params: PlannerCodeParams, words: PlanWords) {
  let valid = true;
  const number = (key: string) => {
    const value = params[key];
    if (typeof value === 'number' && Number.isFinite(value)) return value;
    valid = false;
    return 0;
  };
  const token = (key: string) => {
    const value = params[key];
    if (typeof value === 'string' && value) return value;
    valid = false;
    return '';
  };
  const instant = (key: string) => {
    const value = token(key);
    if (Number.isNaN(Date.parse(value))) valid = false;
    return value;
  };
  return {
    get valid() { return valid; },
    count: (key: string) => number(key).toLocaleString('ko-KR'),
    // Minutes can carry a fraction; a shortfall reads whole minutes, rounded up.
    minutes: (key: string) => spanLabel(Math.ceil(Math.abs(number(key)))),
    // A title always ends in "할 일", so the particles after it are fixed.
    task: (key: string, fallback = '어떤 할 일') => {
      const title = words.title(token(key));
      return title ? `“${title}” 할 일` : fallback;
    },
    date: (key: string) => {
      const value = token(key);
      if (!/^\d{4}-\d{2}-\d{2}$/.test(value) || Number.isNaN(Date.parse(`${value}T00:00:00Z`))) { valid = false; return ''; }
      return dayLabel(value);
    },
    at: (key: string) => {
      const value = instant(key);
      return valid ? instantLabel(value, words.zone, words.format) : '';
    },
    time: (startKey: string, endKey: string) => {
      const start = instant(startKey);
      const end = instant(endKey);
      if (!valid) return '';
      const block = blockTime(start, end, words.zone, words.format);
      return `${dayLabel(block.date)} ${block.time}`;
    },
    policy: (key: string) => {
      const policy = policies[token(key) as PlannerPolicy];
      if (!policy) valid = false;
      return policy ?? { label: '', summary: '' };
    },
    weekday: (key: string) => {
      const day = weekdays.find((item) => item.iso === number(key));
      if (!day) valid = false;
      return day?.label ?? '';
    },
    choice: (key: string, choices: Record<string, string>) => {
      const value = choices[token(key)];
      if (value === undefined) valid = false;
      return value ?? '';
    },
  };
}

type ParamReader = ReturnType<typeof paramReader>;

const preferenceFields = { maxDailyFocusMin: '하루 최대 집중', breakAfterMin: '쉬기 전 최대 연속 집중', breakMin: '쉬는 시간' };
const splitReasons = { break_after: '쉬는 시간 규칙에 맞게', daily_cap: '하루 집중 한도에 맞게' };

// One Korean sentence per scheduler code (crates/planner/scheduler codes.rs):
// the generator's lines, the input checks and the validator's findings.
const explanations: Record<string, (r: ParamReader) => string> = {
  policy_summary: (r) => { const policy = r.policy('policy'); return `‘${policy.label}’ 방식: ${policy.summary}`; },
  placement_summary: (r) => {
    const retained = r.count('retainedCount');
    const kept = retained === '0' ? '' : ` 기존 블록 ${retained}개는 그대로 두었습니다.`;
    return `필요한 ${r.minutes('requiredMin')} 가운데 ${r.minutes('placedMin')}을 블록 ${r.count('blockCount')}개에 넣었습니다.${kept}`;
  },
  constraints_satisfied: () => '지켜야 할 규칙을 모두 지켰습니다.',
  infeasible_summary: (r) => `지켜야 할 규칙에 어긋나는 곳이 ${r.count('violationCount')}건 있어 이 일정안은 그대로 확정할 수 없습니다.`,
  heuristic_insufficient_available_time: () => '마감 전까지 쓸 수 있는 가용 시간이 모자라 일부를 넣지 못했습니다.',
  heuristic_no_contiguous_window: () => '나눌 수 없는 할 일을 한 번에 넣을 만큼 긴 빈 시간이 없습니다.',
  heuristic_estimate_not_grid_aligned: () => '예상 시간이 5분 단위가 아니어서 5분 단위로 맞추고 남는 시간은 넣지 않았습니다.',
  heuristic_estimate_below_grid: () => '남은 시간이 5분보다 짧아 블록을 만들지 않았습니다.',
  heuristic_session_bounds_infeasible: () => '한 번에 할 시간의 최소·최대로는 남은 시간을 나눌 수 없어 블록 하나로 넣었습니다.',
  unplaced_minutes: (r) => `넣지 못한 시간은 ${r.minutes('deficitMin')}입니다.`,
  capacity_deficit: (r) => `가용 시간이 ${r.minutes('capacityDeficitMin')} 모자랍니다.`,
  replan_bound_exceeded: (r) => `바뀐 블록이 ${r.count('changedBlocks')}개로, 바꿀 수 있는 ${r.count('bound')}개(영향받은 기존 블록 ${r.count('affectedExistingBlocks')}개의 두 배 더하기 2)를 넘습니다. 영향받지 않은 블록은 그대로 두었습니다.`,
  input_rejected: (r) => `입력값에 문제가 ${r.count('issueCount')}건 있어 일정을 만들지 않았습니다.`,
  heuristic_blocked_by_predecessor: () => '먼저 할 일이 들어가지 못해 그 뒤의 할 일도 넣지 못했습니다.',
  auto_split_long_task: (r) => `${r.task('taskId')}은 한 번에 하기에 길어 ${r.choice('reason', splitReasons)} 최대 ${r.minutes('sessionMaxMin')}씩 나눠 넣었습니다.`,

  input_invalid_time_zone: () => '시간대가 올바르지 않습니다.',
  input_invalid_horizon_instant: () => '계획 기간에 올바르지 않은 시각이 있습니다.',
  input_horizon_not_increasing: () => '계획 기간의 끝은 시작보다 늦어야 합니다.',
  input_horizon_too_long: (r) => `계획 기간은 ${r.count('maxDays')}일까지 정할 수 있습니다.`,
  input_invalid_now: () => '현재 시각이 올바르지 않습니다.',
  input_duplicate_task: (r) => `${r.task('taskId')}이 두 번 들어 있습니다.`,
  input_invalid_estimate: (r) => `${r.task('taskId')}의 예상 시간은 0분에서 ${r.count('maxMin')}분 사이여야 합니다.`,
  input_invalid_buffer: (r) => `${r.task('taskId')}의 마감 전 여유는 0분에서 ${r.count('maxMin')}분 사이여야 합니다.`,
  input_invalid_session_minutes: (r) => `${r.task('taskId')}의 한 번에 할 시간은 0분에서 ${r.count('maxMin')}분 사이여야 합니다.`,
  input_invalid_session_bounds: (r) => `${r.task('taskId')}의 한 번에 할 시간 최소·최대가 올바르지 않습니다.`,
  input_invalid_task_window_instant: (r) => `${r.task('taskId')}의 시작 가능 시각이나 마감이 올바르지 않습니다.`,
  input_task_window_empty: (r) => `${r.task('taskId')}의 시작 가능 시각이 마감(여유 포함)과 같거나 늦습니다.`,
  input_invalid_preference: (r) => `‘${r.choice('field', preferenceFields)}’ 설정은 0분에서 ${r.count('maxMin')}분 사이여야 합니다.`,
  input_unknown_dependency: (r) => `${r.task('taskId')}이 기다리는 할 일이 목록에 없습니다.`,
  input_dependency_cycle: () => '할 일끼리 서로를 기다립니다.',
  input_invalid_weekday: () => '가용 시간의 요일이 올바르지 않습니다.',
  input_invalid_availability_window: (r) => `${r.weekday('weekday')} 가용 시간이 올바르지 않습니다.`,
  input_invalid_exception_date: () => '예외 날짜가 올바르지 않습니다.',
  input_exception_partial_window: () => '예외의 시작과 끝 시각은 함께 넣거나 둘 다 비워야 합니다.',
  input_invalid_exception_window: () => '예외의 시간이 올바르지 않습니다.',
  input_commitment_invalid_instant: () => '약속에 올바르지 않은 시각이 있습니다.',
  input_commitment_end_before_start: () => '시작하기 전에 끝나는 약속이 있습니다.',
  input_commitment_too_long: (r) => `약속은 ${r.count('maxDays')}일까지 이어질 수 있습니다.`,
  input_unknown_block_task: () => '블록이 목록에 없는 할 일을 가리킵니다.',
  input_invalid_block_instant: (r) => `${r.task('taskId')}의 블록에 올바르지 않은 시각이 있습니다.`,
  input_block_sub_millisecond: (r) => `${r.task('taskId')}의 블록 시각이 밀리초보다 세밀합니다.`,
  input_block_off_grid: (r) => `${r.task('taskId')}의 블록이 5분 단위에 맞지 않습니다.`,
  input_block_end_before_start: (r) => `${r.task('taskId')}의 블록이 시작하기 전에 끝납니다.`,
  input_block_too_long: (r) => `${r.task('taskId')}의 블록은 ${r.count('maxDays')}일까지 이어질 수 있습니다.`,

  h0_unknown_task: () => '블록이 계획에 없는 할 일을 가리킵니다.',
  h0_outside_horizon: (r) => `${r.task('taskId')}의 블록(${r.time('startAt', 'endAt')})이 계획 기간 밖에 있습니다.`,
  h1_same_task_overlap: (r) => `${r.task('taskId')}의 블록끼리 겹칩니다.`,
  h1_tasks_overlap: (r) => `${r.task('taskId')}과 ${r.task('otherTaskId', '다른 할 일')}의 블록이 겹칩니다.`,
  h1_commitment_overlap: (r) => `${r.task('taskId')}의 블록(${r.time('startAt', 'endAt')})이 약속과 겹칩니다.`,
  h1_active_block_overlap: () => '확정하려는 블록이 이미 확정한 다른 블록과 겹칩니다. 일정안을 다시 만든 뒤 골라 주세요.',
  h2_outside_availability: (r) => `${r.task('taskId')}의 블록(${r.time('startAt', 'endAt')})이 가용 시간 밖에 있습니다.`,
  h3_dependency_order: (r) => `${r.task('taskId')}이 ${r.task('dependencyId', '먼저 할 일')}이 끝나기 전에 시작합니다.`,
  h4_before_earliest_start: (r) => `${r.task('taskId')}이 시작 가능 시각(${r.at('earliestStartAt')})보다 먼저 시작합니다.`,
  h4_inside_due_buffer: (r) => `${r.task('taskId')}이 마감(${r.at('dueAt')}) 전 여유 ${r.minutes('bufferMin')} 안에서 끝납니다.`,
  h4_after_due: (r) => `${r.task('taskId')}이 마감(${r.at('dueAt')})보다 늦게 끝납니다.`,
  h5_unsplittable_no_remaining: (r) => `나눌 수 없는 ${r.task('taskId')}은 남은 시간이 없어 블록이 없어야 합니다.`,
  h5_unsplittable_required_out_of_bounds: (r) => `나눌 수 없는 ${r.task('taskId')}에 필요한 ${r.minutes('requiredMin')}이 한 번에 할 시간(${r.minutes('minSessionMin')}~${r.minutes('maxSessionMin')})을 벗어납니다.`,
  h5_unsplittable_single_block: (r) => `나눌 수 없는 ${r.task('taskId')}은 ${r.minutes('requiredMin')}짜리 블록 하나로 넣어야 합니다.`,
  h5_session_out_of_bounds: (r) => `${r.task('taskId')}의 ${r.minutes('durationMin')} 블록(${r.time('startAt', 'endAt')})이 한 번에 할 시간(${r.minutes('minSessionMin')}~${r.minutes('maxSessionMin')})을 벗어납니다.`,
  h6_daily_focus_exceeded: (r) => `${r.date('date')} 집중 시간(${r.minutes('totalMin')})이 하루 한도(${r.minutes('maxDailyFocusMin')})를 넘습니다.`,
  h6_break_missing: (r) => `${r.date('date')}에 ${r.minutes('breakAfterMin')} 넘게 이어서 집중하는 사이에 ${r.minutes('breakMin')} 쉬는 시간이 없습니다.`,
  h7_deficit: (r) => `${r.task('taskId')}에 ${r.minutes('shortMin')}이 모자랍니다.`,
  h7_overallocated: (r) => `${r.task('taskId')}에 ${r.minutes('excessMin')}이 더 들어갔습니다.`,
  h8_invalid_time_zone: () => '시간대가 올바르지 않습니다.',
  h8_invalid_horizon: () => '계획 기간에 올바르지 않은 시각이 있습니다.',
  h8_invalid_instant: (r) => `${r.task('taskId')}의 블록에 올바르지 않은 시각이 있습니다.`,
  h8_sub_millisecond: (r) => `${r.task('taskId')}의 블록 시각이 밀리초보다 세밀합니다.`,
  h8_off_grid: (r) => `${r.task('taskId')}의 블록이 5분 단위에 맞지 않습니다.`,
  h8_end_before_start: (r) => `${r.task('taskId')}의 블록이 시작하기 전에 끝납니다.`,

  diversity_dropped: (r) => `같은 일정안이 나와 ${r.count('total')}개 가운데 ${r.count('kept')}개만 보입니다.`,
  diversity_distinct: (r) => `방식마다 다른 일정안 ${r.count('total')}개를 만들었습니다.`,
};

/** A plan's explanation line or diversity note in Korean; null for a code this build does not know or a parameter it cannot read. */
export function explanationText(item: PlannerCodedItem, words: PlanWords): string | null {
  const render = Object.prototype.hasOwnProperty.call(explanations, item.code) ? explanations[item.code] : undefined;
  if (!render || typeof item.params !== 'object' || item.params === null) return null;
  const reader = paramReader(item.params, words);
  const text = render(reader);
  return reader.valid ? text : null;
}

// What each rule is about, for a finding whose code this build cannot word.
const ruleTexts: Record<string, string> = {
  H0: '계획에 없는 할 일이나 계획 기간 밖의 블록이 있습니다.',
  H1: '블록이 다른 블록이나 약속과 겹칩니다.',
  H2: '블록이 가용 시간 밖에 있습니다.',
  H3: '먼저 끝내야 하는 할 일보다 먼저 시작하는 할 일이 있습니다.',
  H4: '블록이 시작 가능 시각이나 마감을 지키지 못합니다.',
  H5: '블록 길이가 한 번에 할 시간의 범위를 벗어납니다.',
  H6: '하루 집중 한도나 쉬는 시간 규칙을 넘습니다.',
  H7: '모든 할 일을 넣을 시간이 모자랍니다.',
  H8: '블록 시각이 5분 단위가 아니거나 시간대가 올바르지 않습니다.',
};

/** A broken schedule rule in Korean. */
export function violationText(violation: PlannerViolation, words: PlanWords): string {
  return explanationText({ code: violation.message_code, params: violation.params }, words)
    ?? ruleTexts[violation.code] ?? '일정이 지켜야 할 규칙에 맞지 않습니다.';
}


// ---- 오늘의 블록 (TodayPlan.svelte) ----

/**
 * The pane note for the day's slack: "여유 45분", or "마감 위험 · 여유 −30분"
 * below zero (the words carry the risk, not the colour); null when no due
 * counts toward it.
 */
export function slackNote(today: Pick<PlannerToday, 'slack_min' | 'risk'>): string | null {
  const minutes = today.slack_min;
  if (minutes < 0) return `마감 위험 · 여유 −${spanLabel(-minutes)}`;
  if (minutes > 0) return `여유 ${spanLabel(minutes)}`;
  return today.risk.level === 'high' ? '마감 위험' : null;
}

/**
 * What the day holds besides its blocks shown (DECISIONS D36): "외 2개" for the
 * blocks still to do past the three, "오늘 끝낸 블록 1개" for those finished;
 * empty when there is neither.
 */
export function dayCounts(today: Pick<PlannerToday, 'done_count' | 'more_count'>): string {
  const parts: string[] = [];
  if (today.more_count > 0) parts.push(`외 ${today.more_count}개`);
  if (today.done_count > 0) parts.push(`오늘 끝낸 블록 ${today.done_count}개`);
  return parts.join(' · ');
}

/** Why the day is at risk, in Korean. */
export function riskText(reason: PlannerRiskReason): string {
  switch (reason.code) {
    case 'task_overdue': return reason.title ? `“${reason.title}” 할 일의 마감이 지났습니다.` : '마감이 지난 할 일이 있습니다.';
    case 'negative_slack': return `마감까지 시간이 ${spanLabel(Math.ceil(Math.abs(reason.minutes)))} 모자랍니다.`;
    case 'daily_focus_cap_exceeded': return `오늘 남은 블록(${spanLabel(Math.ceil(reason.minutes))})이 하루 집중 한도를 넘습니다.`;
    default: return '오늘 일정에 마감 위험이 있습니다.';
  }
}


// ---- 집중 (FocusView.svelte and the sidebar's focus row) ----

export { focusClock, focusCursor, focusSeconds, focusStateLabel, pausedSeconds } from './focus';

/** The one-tap review's outcomes (SERVER-SPEC §3.10), in the order offered. */
export const reviewOutcomes: { id: PlannerReviewOutcome; label: string }[] = [
  { id: 'done', label: '다 했음' },
  { id: 'partial', label: '일부만 함' },
  { id: 'blocked', label: '막힘' },
];

/** The review's reason chips, every one the contract allows, in its order. */
export const reasonChips: { id: PlannerReasonChip; label: string }[] = [
  { id: 'focus_lost', label: '집중이 흐트러짐' },
  { id: 'interrupted', label: '방해받음' },
  { id: 'task_larger', label: '생각보다 큼' },
  { id: 'task_smaller', label: '생각보다 작음' },
  { id: 'blocked_dependency', label: '앞선 일에 막힘' },
  { id: 'low_energy', label: '기운이 없음' },
  { id: 'other', label: '기타' },
];

/**
 * What a saved review left, in Korean: the task's first estimate against the
 * focus of all its finished sessions, and whether the pair can teach the
 * estimates (a missing estimate or no focus cannot).
 */
export function reviewSummary(feedback: PlannerEstimationFeedback): { figures: string; note: string | null } {
  const estimate = feedback.estimated_p50 > 0 ? `예상 ${spanLabel(Math.round(feedback.estimated_p50))}` : '예상 시간 없음';
  const actual = `이 할 일에 집중한 시간 모두 ${spanLabel(Math.round(feedback.actual_focus_min))}`;
  const note = feedback.quality === 'outlier' ? '예상 시간이 없거나 집중한 시간이 0분이라 예상 시간을 고치는 데 쓰지 않습니다.'
    : feedback.quality === 'excluded' ? '예상 시간을 고치는 데서 뺀 기록입니다.' : null;
  return { figures: `${estimate} · ${actual}`, note };
}


// ---- 겹친 블록 (BlockConflicts.svelte, DECISIONS D47) ----

/**
 * The plans in force whose blocks ahead lie over the appointments `ids`
 * (planner_list_block_conflicts). A failed read is no conflict: the save it
 * follows has gone through, and detection (when on) still finds them.
 */
export async function blockConflicts(ids: string[]): Promise<PlannerBlockConflict[]> {
  if (!ids.length) return [];
  try {
    return await invoke<PlannerBlockConflict[]>('planner_list_block_conflicts', { commitmentIds: ids.slice(0, 500) });
  } catch {
    return [];
  }
}

// ---- 약속 (CommitmentDialog.svelte, PlannerCommitments.svelte, CalendarView.svelte) ----

const ruleDays = ['MO', 'TU', 'WE', 'TH', 'FR', 'SA', 'SU'];

/** The ISO weekday (1 Monday … 7 Sunday) of a `YYYY-MM-DD`. */
export function isoWeekday(date: string): number {
  return new Date(`${date}T00:00:00Z`).getUTCDay() || 7;
}

function realDate(date: string): boolean {
  const parsed = Date.parse(`${date}T00:00:00Z`);
  return /^\d{4}-\d{2}-\d{2}$/.test(date) && !Number.isNaN(parsed) && new Date(parsed).toISOString().startsWith(date);
}

/** A weekly repetition as the 약속 dialog edits it: ISO weekdays and an optional last day, inclusive, on the appointment's wall clock. */
export interface WeeklyRepeat { days: number[]; until: string | null }

/** The rule of a weekly repetition in the form 말로 적기 writes too: `FREQ=WEEKLY;BYDAY=MO,WE`, then `;UNTIL=YYYYMMDD` for a last day. */
export function weeklyRule(repeat: WeeklyRepeat): string {
  const days = [...new Set(repeat.days)].sort((a, b) => a - b).map((day) => ruleDays[day - 1]).join(',');
  return `FREQ=WEEKLY;BYDAY=${days}${repeat.until ? `;UNTIL=${repeat.until.replaceAll('-', '')}` : ''}`;
}

/**
 * The weekly repetition a rule is, or null for any other, which the dialog
 * keeps as 직접 지정한 반복: `FREQ=WEEKLY` with `BYDAY` (without it, the
 * weekday of the first day `start`), a date `UNTIL`, and at most `INTERVAL=1`
 * and `WKST=MO`, which change nothing.
 */
export function weeklyRepeat(rule: string, start: string): WeeklyRepeat | null {
  const parts = new Map<string, string>();
  for (const part of rule.toUpperCase().split(';')) {
    const [key, value, ...rest] = part.split('=');
    if (value === undefined || rest.length || parts.has(key)) return null;
    parts.set(key, value);
  }
  if (parts.get('FREQ') !== 'WEEKLY') return null;
  for (const [key, value] of parts) {
    if (['FREQ', 'BYDAY', 'UNTIL'].includes(key) || (key === 'INTERVAL' && value === '1') || (key === 'WKST' && value === 'MO')) continue;
    return null;
  }
  const byDay = parts.get('BYDAY');
  const days = byDay === undefined ? [isoWeekday(start)] : byDay.split(',').map((code) => ruleDays.indexOf(code) + 1);
  if (days.includes(0)) return null;
  const text = parts.get('UNTIL');
  const until = text === undefined ? null : `${text.slice(0, 4)}-${text.slice(4, 6)}-${text.slice(6, 8)}`;
  if (until !== null && !(/^\d{8}$/.test(text!) && realDate(until))) return null;
  return { days: [...new Set(days)].sort((a, b) => a - b), until };
}

/** What a 약속 dialog that wrote something tells its opener: a line for the status or an error, after which it reads again, and the day of a one-time appointment it wrote. */
export interface CommitmentOutcome { feedback?: string; error?: string; date?: string }

/** The first day on or after `date` that falls on one of `days` (ISO weekdays): where a weekly appointment starts. */
export function firstWeekday(date: string, days: number[]): string {
  for (let offset = 0; offset < 7; offset += 1) {
    const day = addDays(date, offset);
    if (days.includes(isoWeekday(day))) return day;
  }
  return date;
}

/** "매주 월·수", "매주 화 · 12월 22일 (화)까지" or "매일"; "직접 지정한 반복" for a rule this screen does not edit; '' for none. */
export function repeatLabel(rule: string | null, start: string): string {
  if (rule === null) return '';
  const repeat = weeklyRepeat(rule, start);
  if (!repeat) return '직접 지정한 반복';
  const days = repeat.days.length === 7 ? '매일' : `매주 ${repeat.days.map((day) => weekdays[day - 1].label.slice(0, 1)).join('·')}`;
  return repeat.until ? `${days} · ${dayLabel(repeat.until)}까지` : days;
}

/** The local days of `zone` that `[start, end)` covers, first to last. */
export function spannedDays(start: string, end: string, zone: string): string[] {
  const from = Date.parse(start);
  const days = [zonedParts(from, zone).date];
  const last = zonedParts(Math.max(from, Date.parse(end) - 1), zone).date;
  while (days[days.length - 1] < last && days.length < 400) days.push(addDays(days[days.length - 1], 1));
  return days;
}

/** Every appointment of the window `[from, to)` with its occurrences there, a page of 100 after another. */
export async function listCommitments(from: string, to: string): Promise<PlannerListedCommitment[]> {
  const items: PlannerListedCommitment[] = [];
  let cursor: string | null = null;
  do {
    const query: PlannerCommitmentQuery = cursor ? { from, to, limit: 100, cursor } : { from, to, limit: 100 };
    const page: PlannerCommitmentPage = await invoke<PlannerCommitmentPage>('planner_list_commitments', { query });
    items.push(...page.items);
    cursor = page.next_cursor;
  } while (cursor);
  return items;
}


// ---- 내 패턴 and the estimate of one task (EstimationProfile.svelte, PlannerTasks.svelte) ----

/** 계획 세우기's step kinds, as 내 패턴 names the groups of samples. */
export const stepKinds: Record<PlannerStepKind, string> = { prep: '준비', work: '작업', review: '검토', buffer: '여유' };

/** The longest estimate planner_set_task_estimate takes, in minutes. */
export const ESTIMATE_MAX = 100_000;

const P50_RANGE = '예상 시간은 1분에서 100,000분 사이로 정해 주세요.';
const P90_RANGE = '넉넉하게 잡은 시간은 예상 시간 이상, 100,000분 이하로 정해 주세요.';

/**
 * Reads a form's 예상 시간 (the text of its 보통 and 넉넉히 minutes) as
 * planner_set_task_estimate takes it, with the backend's words for numbers it
 * would refuse: `input` to send, null while both are empty on a task without
 * an estimate (`required` once it has one: an estimate cannot be taken away);
 * an empty 넉넉히 leaves the spread to the backend.
 */
export function estimateInput(p50: string, p90: string, required: boolean): { input: PlannerTaskEstimateInput | null } | { error: string; field: 'p50' | 'p90' } {
  const usual = p50.trim();
  const cautious = p90.trim();
  if (!usual) {
    if (required) return { error: '예상 시간은 비울 수 없습니다. 보통 걸리는 시간을 넣어 주세요.', field: 'p50' };
    return cautious ? { error: '보통 걸리는 시간을 먼저 넣어 주세요.', field: 'p50' } : { input: null };
  }
  const minutes = Number(usual);
  if (!/^\d+$/.test(usual) || minutes < 1 || minutes > ESTIMATE_MAX) return { error: P50_RANGE, field: 'p50' };
  if (!cautious) return { input: { p50_minutes: minutes } };
  const roomy = Number(cautious);
  if (!/^\d+$/.test(cautious) || roomy < minutes || roomy > ESTIMATE_MAX) return { error: P90_RANGE, field: 'p90' };
  return { input: { p50_minutes: minutes, p90_minutes: roomy } };
}

/** How learning treats a sample now: it counts, it is too unlike the rest (or lacks a number), the user left it out, or a later sample of its task counts instead. */
export type EstimationStanding = 'counted' | 'outlier' | 'excluded' | 'superseded';

function later(a: PlannerEstimationItem, b: PlannerEstimationItem): boolean {
  const [left, right] = [Date.parse(a.created_at), Date.parse(b.created_at)];
  return left !== right ? left > right : a.feedback_id > b.feedback_id;
}

/**
 * Each sample's standing by feedback id, as the core's classify_samples has
 * it: only the latest sample of a task that is not excluded and has both
 * numbers is its candidate, and a candidate counts unless it is an outlier.
 */
export function estimationStandings(items: PlannerEstimationItem[]): Map<string, EstimationStanding> {
  const candidates = new Map<string, PlannerEstimationItem>();
  for (const item of items) {
    if (item.excluded || item.estimated_p50 <= 0 || item.actual_focus_min <= 0) continue;
    const held = candidates.get(item.task_id);
    if (!held || later(item, held)) candidates.set(item.task_id, item);
  }
  return new Map(items.map((item) => [item.feedback_id, item.excluded ? 'excluded'
    : item.quality === 'outlier' ? 'outlier'
      : candidates.get(item.task_id)?.feedback_id === item.feedback_id ? 'counted' : 'superseded']));
}

/** Fewer counted samples than this and 내 패턴 does not compare estimates with actual time. */
export const ESTIMATION_MIN_SAMPLES = 3;

/** The focus actually spent over the estimated time, summed over the counted samples; null below ESTIMATION_MIN_SAMPLES of them. */
export function estimationRatio(items: PlannerEstimationItem[], standings: Map<string, EstimationStanding>): number | null {
  const counted = items.filter((item) => standings.get(item.feedback_id) === 'counted');
  const estimated = counted.reduce((sum, item) => sum + item.estimated_p50, 0);
  if (counted.length < ESTIMATION_MIN_SAMPLES || estimated <= 0) return null;
  return counted.reduce((sum, item) => sum + item.actual_focus_min, 0) / estimated;
}

/** "1.5배": a ratio to two decimals at most. */
export function ratioLabel(ratio: number): string {
  return `${Number(ratio.toFixed(2)).toLocaleString('ko-KR')}배`;
}

/** "예상보다 20% 더 걸립니다": which way actual time leans from the estimate; within 5% it is as estimated. */
export function leanText(ratio: number): string {
  const percent = Math.round(Math.abs(ratio - 1) * 100);
  if (ratio > 1.05) return `예상보다 ${percent}% 더 걸립니다.`;
  if (ratio < 0.95) return `예상보다 ${percent}% 덜 걸립니다.`;
  return '대체로 예상한 만큼 걸립니다.';
}

/** "보통 · 50%": a confidence (0 to 1) as a level and a percentage. */
export function confidenceLabel(confidence: number): string {
  const level = confidence < 0.4 ? '낮음' : confidence < 0.7 ? '보통' : '높음';
  return `${level} · ${Math.round(confidence * 100)}%`;
}
