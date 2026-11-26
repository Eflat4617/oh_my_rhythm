<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { CybercampusCourse, CybercampusStatus, PlannerAvailability, PlannerBlockConflict, PlannerCommitment, PlannerCommitmentDraft, PlannerCommitmentKind, PlannerSemesterSettings, PlannerTerm, PlannerTimetable, PlannerTimetableRow, PlannerTimetableRowInput, ServerChecks } from './types';
  import { overloadOnServerText, readServerChecks, saveServerChecks } from './server-checks';
  import { deviceSyncError } from './device-sync';
  import { clock } from './clock.svelte';
  import { confirmAction } from './confirm';
  import CybercampusTimetable from './CybercampusTimetable.svelte';
  import type { TimetableAddition } from './cybercampus-timetable';
  import { addDays, blockConflicts, blockTime, dayLabel, isoWeekday, minutesOf, plannerError, plannerErrorCode, plannerIssues, systemZone, weekdays, weeklyRepeat, zonedParts, type CommitmentOutcome } from './planner';
  import BlockConflicts from './BlockConflicts.svelte';
  import CampusTermDates from './CampusTermDates.svelte';
  import CommitmentDialog from './CommitmentDialog.svelte';
  import Hint from './Hint.svelte';
  import PlannerCapture from './PlannerCapture.svelte';
  import TimeField from './TimeField.svelte';
  import type { ExamPrepRequest } from './ExamPrepFlow.svelte';

  // 설정 › 학기 (PHASE4-PLAN §2.1, §2.2 and §2.5, DECISIONS D38–D40): the terms,
  // the chosen term's timetable and its exams and make-up classes, and the
  // three switches of the 학기 extension. A term is a run of days the person
  // enters; its timetable is a table of weekly classes (course, weekdays, start,
  // end, place) edited here and saved in one go against the term's version,
  // and the backend makes each row a weekly appointment from the first of its
  // weekdays on or after the first day to the last day. Rows come from typing
  // (the default), from the Cybercampus courses already synced (while that
  // extension is on: the names, and the weekdays and times the course cards
  // state, Korean time, so only while the rows are read in Seoul; the others
  // are asked for and no request is made) or from a pasted timetable the AI 도우미 reads (while it is on: 말로 적기's
  // appointment reading, whose weekly drafts become rows). Nothing in the
  // table is stored before 시간표 저장. Exams and make-up classes are single
  // appointments of the term, added and changed in the 약속 dialog.
  let { desktop, planner, cybercampus = false, campus = false, capture = false, onassistant, onextensions, oncybercampus, onexamprep }: {
    desktop: boolean;
    // The planner extension is on: without it every write here is refused.
    planner: boolean;
    // The Cybercampus extension is on: its synced courses can start rows.
    cybercampus?: boolean;
    // 생활 정보 is on: the academic calendar's 개강 rows are offered as the first day.
    campus?: boolean;
    // The AI 도우미 extension is on: a pasted timetable can be read.
    capture?: boolean;
    // Opens 설정 › AI 도우미.
    onassistant: () => void;
    // Opens 설정 › 확장 기능.
    onextensions: () => void;
    // Opens 설정 › 사이버캠퍼스 (its login), from 사이버캠퍼스에서 시간 읽기.
    oncybercampus?: () => void;
    // Opens 시험 준비 for the term (C20); none while the planner is off.
    onexamprep?: (request: ExamPrepRequest) => void;
  } = $props();

  interface TermForm { title: string; start_date: string; end_date: string }
  interface Row {
    key: string;
    id: string | null;
    version: number | null;
    title: string;
    weekdays: number[];
    start: string | null;
    end: string | null;
    location: string;
    course_key: string | null;
  }
  type Switch = keyof PlannerSemesterSettings;

  const MAX_ROWS = 60;
  const TERM_STALE = '그사이 다른 곳에서 학기가 바뀌어 최신 내용을 다시 불러왔습니다. 확인한 뒤 다시 고쳐 주세요.';
  const TABLE_STALE = '그사이 다른 곳에서 시간표가 바뀌어 최신 내용을 다시 불러왔습니다. 확인한 뒤 다시 고쳐 주세요.';
  const switches: { id: Switch; label: string; hint: string }[] = [
    { id: 'calendar_view', label: '캘린더에 학기 보기', hint: '캘린더에서 달 보기와 함께 학기 전체를 주마다 보는 보기를 고를 수 있게 합니다. 주마다 확정한 블록과 남은 예상 시간을 가용 시간에 견주어 보여 줍니다.' },
    { id: 'exam_prep', label: '시험 준비', hint: '시험마다 개념 정리, 문제 풀이, 최종 복습 할 일을 만들고 시험 전까지 일정안을 짜는 시험 준비 버튼을 보입니다. 누를 때만 만듭니다.' },
    { id: 'overload_alerts', label: '과부하 주 알림', hint: '앞으로 4주 가운데 할 일이 가용 시간보다 많을 것 같은 가장 이른 주를 하루에 한 번 알립니다. 알림·백그라운드에서 알림을 켜 두어야 보냅니다. 알림을 누르면 캘린더의 학기 보기에서 그 주가 열립니다.' },
  ];

  let zone = $state(systemZone());
  let today = $state('');
  let terms = $state<PlannerTerm[]>([]);
  // The term shown, or null for a new one.
  let selected = $state<string | null>(null);
  let timetable = $state<PlannerTimetable | null>(null);
  let rows = $state<Row[]>([]);
  // Messages the backend gave a row, by its key.
  let rowErrors = $state<Record<string, string>>({});
  let others = $state<PlannerCommitment[]>([]);
  let termForm = $state<TermForm>({ title: '', start_date: '', end_date: '' });
  let settings = $state<PlannerSemesterSettings | null>(null);
  let courses = $state<CybercampusCourse[]>([]);
  let loading = $state(true);
  let loadFailed = $state(false);
  let busy = $state(false);
  let pasting = $state(false);
  // A save was tried: every row's problem shows, not only those of rows already touched.
  let attempted = $state(false);
  let dialog = $state<{ commitment: PlannerCommitment | null; kind: PlannerCommitmentKind; date: string } | null>(null);
  let termFeedback = $state('');
  let termError = $state('');
  let tableFeedback = $state('');
  let tableError = $state('');
  // A saved timetable's classes over blocks of plans in force (DECISIONS D47), one key per save.
  let classConflicts = $state<{ ids: string[]; conflicts: PlannerBlockConflict[]; key: number } | null>(null);
  let conflictMessage = $state('');
  let conflictKeys = 0;
  let examFeedback = $state('');
  let examError = $state('');
  let switchError = $state('');
  // A Rhythm 계정's device: the account's server checks the 과부하 주 (서버가 확인합니다, B38, C36).
  let checks = $state<ServerChecks | null>(null);
  let sequence = 0;
  let active = true;

  let current = $derived(selected ? terms.find((item) => item.id === selected) ?? null : null);
  // Terms whose dates overlap: this device refuses to make them, but device sync's merge can bring
  // another device's term over one of this device's (it leaves both, PHASE5-PLAN §2.5; task Z4).
  let overlapping = $derived(terms.filter((item) => terms.some((other) => other.id !== item.id && other.start_date <= item.end_date && item.start_date <= other.end_date)));
  let saved = $derived(timetable ? JSON.stringify(timetable.rows.map(rowOf).map(comparable)) : '[]');
  let dirty = $derived(JSON.stringify(rows.map(comparable)) !== saved);
  let problems = $derived(rows.map(rowProblem));
  let firstProblem = $derived(problems.findIndex(Boolean));
  let termDays = $derived(spanOf(termForm.start_date, termForm.end_date));
  let termChanged = $derived(current ? termForm.title.trim() !== current.title || termForm.start_date !== current.start_date || termForm.end_date !== current.end_date : true);
  let datesChanged = $derived(current ? termForm.start_date !== current.start_date || termForm.end_date !== current.end_date : false);
  let termProblem = $derived.by(() => {
    if (!termForm.title.trim()) return '학기 이름을 입력해 주세요.';
    if (!/^\d{4}-\d{2}-\d{2}$/.test(termForm.start_date) || !/^\d{4}-\d{2}-\d{2}$/.test(termForm.end_date)) return '개강일과 종강일을 골라 주세요.';
    if (termForm.end_date < termForm.start_date) return '종강일은 개강일보다 늦어야 합니다.';
    if (termDays < 7 || termDays > 200) return '학기는 7일에서 200일 사이로 정해 주세요.';
    if (terms.some((item) => item.id !== selected && item.start_date <= termForm.end_date && termForm.start_date <= item.end_date)) return '다른 학기와 기간이 겹칩니다. 날짜를 바꿔 주세요.';
    if (datesChanged && dirty) return '시간표에 저장하지 않은 변경이 있습니다. 먼저 시간표를 저장하거나 되돌려 주세요.';
    return '';
  });
  // The term code of the synced courses as the live check of 2026-11-24 read it: 3 is 2학기 and
  // 1 is 1학기; the others are unconfirmed. Only offered as a new term's name, never filled in by itself.
  const termWords: Record<string, string> = { '1': '1학기', '3': '2학기' };
  let suggestedTitle = $derived.by(() => {
    const course = courses[0];
    const word = course ? termWords[course.term] : undefined;
    const title = course && word ? course.year + '년 ' + word : '';
    return title && !terms.some((item) => item.title === title) ? title : '';
  });
  // Synced courses no row was made from yet.
  let freshCourses = $derived(courses.filter((course) => !rows.some((row) => row.course_key === course.course_key)));
  let exams = $derived(others.filter((item) => item.kind === 'exam'));

  onMount(() => {
    void load();
    return () => { active = false; };
  });

  // The hours' zone (a class repeats on its wall clock), the terms and the switches, then the term to show:
  // the one today falls in, else the next one, else the last.
  async function load() {
    loading = true;
    loadFailed = false;
    try {
      const [hours, list, switched] = await Promise.all([
        invoke<PlannerAvailability>('planner_get_availability'),
        invoke<PlannerTerm[]>('planner_list_terms'),
        invoke<PlannerSemesterSettings>('planner_get_semester_settings'),
      ]);
      if (!active) return;
      zone = hours.time_zone;
      today = zonedParts(Date.now(), zone).date;
      terms = list;
      settings = switched;
      checks = await readServerChecks();
      if (!active) return;
      const shown = list.find((item) => item.start_date <= today && today <= item.end_date)
        ?? list.find((item) => item.start_date > today) ?? list[list.length - 1] ?? null;
      await show(shown?.id ?? null);
    } catch (reason) {
      if (active) { loadFailed = true; termError = plannerError(reason); }
    } finally {
      if (active) loading = false;
    }
    if (cybercampus) void loadCourses();
  }

  // The courses the last Cybercampus sync kept (its newest term with courses), read from this device only.
  async function loadCourses() {
    try {
      const status = await invoke<CybercampusStatus>('cybercampus_status');
      if (active) { courses = status.courses; eclassLogin = Boolean(status.id) && !status.rejected; }
    } catch {
      // Without them the table is typed in.
    }
  }

  function rowOf(row: PlannerTimetableRow): Row {
    return { key: row.id, id: row.id, version: row.version, title: row.title, weekdays: [...row.weekdays], start: row.start, end: row.end, location: row.location ?? '', course_key: row.course_key };
  }

  function comparable({ key: _, ...row }: Row) {
    return { ...row, title: row.title.trim(), location: row.location.trim() };
  }

  function formOf(term: PlannerTerm | null): TermForm {
    return term ? { title: term.title, start_date: term.start_date, end_date: term.end_date } : { title: '', start_date: '', end_date: '' };
  }

  // Days from the first to the last, both included; 0 for dates not yet picked.
  function spanOf(start: string, end: string): number {
    const from = Date.parse(start + 'T00:00:00Z');
    const to = Date.parse(end + 'T00:00:00Z');
    return Number.isNaN(from) || Number.isNaN(to) ? 0 : Math.round((to - from) / 86_400_000) + 1;
  }

  // Shows a term (its form, timetable, exams and make-up classes), or the form of a new one.
  async function show(id: string | null) {
    selected = id;
    classConflicts = null;
    conflictMessage = '';
    pasting = false;
    attempted = false;
    rowErrors = {};
    if (!id) {
      timetable = null;
      rows = [];
      others = [];
      termForm = formOf(null);
      return;
    }
    await readTerm(id);
  }

  async function readTerm(id: string) {
    const [table, listed] = await Promise.all([
      invoke<PlannerTimetable>('planner_get_timetable', { termId: id }),
      invoke<PlannerCommitment[]>('planner_list_term_commitments', { termId: id }),
    ]);
    if (!active || selected !== id) return;
    timetable = table;
    rows = table.rows.map(rowOf);
    rowErrors = {};
    terms = terms.map((item) => item.id === id ? table.term : item);
    termForm = formOf(table.term);
    others = listed.filter((item) => !(item.kind === 'class' && item.rrule !== null))
      .sort((a, b) => Date.parse(a.start_at) - Date.parse(b.start_at));
  }

  // The terms and the shown one again, after a refusal that says they changed elsewhere.
  async function reread(keep: string | null) {
    try {
      terms = await invoke<PlannerTerm[]>('planner_list_terms');
      const next = keep && terms.some((item) => item.id === keep) ? keep : terms[0]?.id ?? null;
      await show(next);
    } catch (reason) {
      termError = plannerError(reason);
    }
  }

  function clearMessages() {
    termFeedback = '';
    termError = '';
    tableFeedback = '';
    tableError = '';
    examFeedback = '';
    examError = '';
  }

  async function pick(id: string | null) {
    if (busy || id === selected) return;
    if (dirty) {
      let leave = false;
      try { leave = await confirmAction('시간표에 저장하지 않은 변경이 있습니다. 버리고 다른 학기를 볼까요?', '버리기'); }
      catch { tableError = '확인 창을 열지 못해 학기를 바꾸지 않았습니다.'; return; }
      if (!leave) return;
    }
    clearMessages();
    try { await show(id); }
    catch (reason) { termError = plannerError(reason); }
    await tick();
    document.getElementById('semester-term-title-field')?.focus();
  }

  async function saveTerm() {
    if (busy || termProblem || !termChanged) return;
    busy = true;
    clearMessages();
    try {
      if (!current) {
        const created = await invoke<PlannerTerm>('planner_create_term', { term: { title: termForm.title.trim(), start_date: termForm.start_date, end_date: termForm.end_date } });
        terms = [...terms, created].sort((a, b) => a.start_date.localeCompare(b.start_date));
        await show(created.id);
        termFeedback = '‘' + created.title + '’ 학기를 만들었습니다. 이제 시간표를 넣어 주세요.';
        return;
      }
      const patch: { title?: string; start_date?: string; end_date?: string } = {};
      if (termForm.title.trim() !== current.title) patch.title = termForm.title.trim();
      if (termForm.start_date !== current.start_date) patch.start_date = termForm.start_date;
      if (termForm.end_date !== current.end_date) patch.end_date = termForm.end_date;
      const moved = 'start_date' in patch || 'end_date' in patch;
      const updated = await invoke<PlannerTerm>('planner_update_term', { id: current.id, patch, expectedVersion: current.version });
      terms = terms.map((item) => item.id === updated.id ? updated : item).sort((a, b) => a.start_date.localeCompare(b.start_date));
      if (moved) await readTerm(updated.id);
      else {
        // A new name moves no class: the table and its edits stay, against the term's new version.
        termForm = formOf(updated);
        if (timetable) timetable = { ...timetable, term: updated };
      }
      termFeedback = moved && rows.length ? '학기를 저장했습니다. 수업 ' + rows.length + '개를 새 학기 날짜에 맞췄습니다.' : '학기를 저장했습니다.';
    } catch (reason) {
      const code = plannerErrorCode(reason);
      if (code === 'version_conflict' || code === 'not_found') {
        await reread(code === 'not_found' ? null : selected);
        termError = code === 'not_found' ? plannerError(reason) : TERM_STALE;
      } else termError = plannerError(reason);
    } finally {
      busy = false;
    }
  }

  async function removeTerm() {
    if (busy || !current) return;
    const count = rows.length + others.length;
    let confirmed = false;
    try { confirmed = await confirmAction('‘' + current.title + '’ 학기를 삭제할까요?' + (count ? ' 이 학기의 수업과 시험 ' + count + '개도 모두 삭제됩니다.' : ''), '삭제'); }
    catch { termError = '확인 창을 열지 못해 삭제하지 않았습니다.'; return; }
    if (!confirmed) return;
    busy = true;
    clearMessages();
    const title = current.title;
    try {
      await invoke('planner_delete_term', { id: current.id, expectedVersion: current.version });
      terms = terms.filter((item) => item.id !== current!.id);
      await show(terms.find((item) => item.start_date <= today && today <= item.end_date)?.id ?? terms[0]?.id ?? null);
      termFeedback = '‘' + title + '’ 학기를 삭제했습니다.';
    } catch (reason) {
      const code = plannerErrorCode(reason);
      if (code === 'version_conflict' || code === 'not_found') {
        await reread(code === 'not_found' ? null : selected);
        termError = code === 'not_found' ? plannerError(reason) : TERM_STALE;
      } else termError = plannerError(reason);
    } finally {
      busy = false;
    }
    await tick();
    document.getElementById('semester-term-title-field')?.focus();
  }

  // ---- 시간표 ----

  function rowProblem(row: Row): string {
    if (!row.title.trim()) return '과목 이름을 입력해 주세요.';
    if (!row.weekdays.length) return '요일을 하나 이상 골라 주세요.';
    if (!row.start || !row.end) return '시작과 끝 시각을 정해 주세요.';
    if (minutesOf(row.end) <= minutesOf(row.start)) return '수업이 끝나는 시각은 시작 시각보다 늦어야 합니다.';
    return '';
  }

  function newRow(fields: Partial<Row>): Row {
    return { key: 'new-' + ++sequence, id: null, version: null, title: '', weekdays: [], start: '09:00', end: '10:15', location: '', course_key: null, ...fields };
  }

  async function addRow() {
    if (busy || rows.length >= MAX_ROWS) return;
    const row = newRow({});
    rows.push(row);
    tableFeedback = '';
    await tick();
    document.getElementById('timetable-title-' + row.key)?.focus();
  }

  // A course card's meeting is Korean wall-clock time, and a row's times are read in the hours' zone: it fills the row's
  // weekdays and times only while that zone is Seoul's. A course without one leaves them to be entered; nothing is guessed.
  async function fillCourses() {
    if (busy || !freshCourses.length) return;
    const picked = freshCourses.slice(0, MAX_ROWS - rows.length);
    const korean = zone === 'Asia/Seoul';
    const made = picked.map((course) => {
      const meeting = korean ? course.meeting : null;
      return newRow({ title: course.name, course_key: course.course_key, weekdays: meeting ? [...meeting.weekdays] : [], start: meeting?.start ?? null, end: meeting?.end ?? null });
    });
    rows.push(...made);
    const timed = picked.filter((course) => course.meeting).length;
    tableError = '';
    tableFeedback = '사이버캠퍼스 강좌 ' + made.length + '개로 줄을 만들었습니다. ' + (
      !timed ? '요일과 시각을 넣은 뒤 시간표를 저장해 주세요.'
        : !korean ? '가용 시간의 시간대가 한국이 아니어서 사이버캠퍼스의 수업 시간(한국 시간)은 채우지 않았습니다. 요일과 시각을 넣은 뒤 시간표를 저장해 주세요.'
        : timed === made.length ? '사이버캠퍼스에 적힌 요일과 시각을 확인한 뒤 시간표를 저장해 주세요.'
        : '사이버캠퍼스에 적힌 요일과 시각을 확인하고, 시간이 없는 ' + (made.length - timed) + '개는 요일과 시각을 넣은 뒤 시간표를 저장해 주세요.');
    await tick();
    // The first row still to fill in, else the first one made.
    const first = made.find((row) => !row.weekdays.length) ?? made[0];
    document.getElementById('timetable-row-' + first?.key)?.querySelector<HTMLElement>('.weekday-toggles button')?.focus();
  }

  // 사이버캠퍼스에서 시간 읽기 (DECISIONS U35): the panel reads eClass's lecture times and hands over the rows to add;
  // they join the table unsaved, like every other way of filling it, and rows already there stay as they are.
  let readingTimes = $state(false);
  // A saved login eClass has not refused: only then can the times be read.
  let eclassLogin = $state(false);
  async function takeTimes(made: TimetableAddition[]) {
    const fresh = made.slice(0, MAX_ROWS - rows.length).map((row) => newRow({ title: row.title, course_key: row.course_key, weekdays: [...row.weekdays], start: row.start, end: row.end, location: row.location }));
    rows.push(...fresh);
    readingTimes = false;
    tableError = '';
    tableFeedback = '사이버캠퍼스의 수업 ' + fresh.length + '개를 표에 넣었습니다. 확인한 뒤 시간표를 저장해 주세요.';
    await tick();
    document.getElementById('timetable-row-' + fresh[0]?.key)?.querySelector<HTMLElement>('input')?.focus();
  }

  function removeRow(row: Row) {
    if (busy) return;
    const index = rows.findIndex((item) => item.key === row.key);
    rows.splice(index, 1);
    delete rowErrors[row.key];
    const next = rows[index] ?? rows[index - 1];
    void tick().then(() => (next ? document.getElementById('timetable-title-' + next.key) : document.getElementById('timetable-add'))?.focus());
  }

  function toggleDay(row: Row, day: number) {
    row.weekdays = row.weekdays.includes(day) ? row.weekdays.filter((item) => item !== day) : [...row.weekdays, day].sort((a, b) => a - b);
  }

  // The end keeps its distance from the start while it can, never past the end of the day.
  function setStart(row: Row, value: string | null) {
    if (value && row.start && row.end) {
      const length = Math.max(5, minutesOf(row.end) - minutesOf(row.start));
      const end = Math.min(minutesOf(value) + length, 1440);
      if (end > minutesOf(value)) row.end = String(Math.floor(end / 60)).padStart(2, '0') + ':' + String(end % 60).padStart(2, '0');
    }
    row.start = value;
  }

  // The first and last day a row's class meets in the term shown.
  function meets(row: Row): string {
    if (!current || !row.weekdays.length) return '';
    const days = spanOf(current.start_date, current.end_date);
    let first = '';
    let last = '';
    for (let step = 0; step < days; step += 1) {
      const day = addDays(current.start_date, step);
      if (!row.weekdays.includes(isoWeekday(day))) continue;
      if (!first) first = day;
      last = day;
    }
    return first ? '첫 수업 ' + dayLabel(first) + ' · 마지막 수업 ' + dayLabel(last) : '';
  }

  function revert() {
    if (busy || !timetable) return;
    rows = timetable.rows.map(rowOf);
    rowErrors = {};
    attempted = false;
    tableError = '';
    tableFeedback = '저장하지 않은 변경을 되돌렸습니다.';
  }

  async function saveTimetable() {
    if (busy || !timetable || !dirty) return;
    if (firstProblem >= 0) {
      attempted = true;
      document.getElementById('timetable-row-' + rows[firstProblem].key)?.querySelector<HTMLElement>('input, button')?.focus();
      return;
    }
    const input: PlannerTimetableRowInput[] = rows.map((row) => ({
      ...(row.id && row.version !== null ? { id: row.id, version: row.version } : {}),
      title: row.title.trim(), weekdays: row.weekdays, start: row.start!, end: row.end!, location: row.location.trim() || null, course_key: row.course_key,
    }));
    const keys = rows.map((row) => row.key);
    busy = true;
    tableError = '';
    tableFeedback = '';
    rowErrors = {};
    try {
      const next = await invoke<PlannerTimetable>('planner_put_timetable', { termId: timetable.term.id, rows: input, expectedVersion: timetable.term.version });
      timetable = next;
      rows = next.rows.map(rowOf);
      attempted = false;
      terms = terms.map((item) => item.id === next.term.id ? next.term : item);
      tableFeedback = next.rows.length ? '시간표를 저장했습니다. 수업 ' + next.rows.length + '개가 학기 동안 매주 시간을 비워 둡니다.' : '시간표를 저장했습니다.';
      // Classes over blocks already planned: each plan's 다시 맞추기 is offered (DECISIONS D47).
      const ids = next.rows.map((row) => row.id);
      const conflicts = await blockConflicts(ids);
      conflictMessage = '';
      classConflicts = conflicts.length ? { ids, conflicts, key: ++conflictKeys } : null;
    } catch (reason) {
      const code = plannerErrorCode(reason);
      if (code === 'version_conflict' || code === 'not_found') {
        const message = plannerError(reason);
        await reread(/학기/.test(message) ? null : selected);
        tableError = code === 'version_conflict' ? TABLE_STALE : message;
      } else {
        // A row the backend refused keeps its edit and says why beside it.
        for (const issue of plannerIssues(reason)) {
          const index = Number(/^\/rows\/(\d+)\//.exec(issue.path)?.[1] ?? NaN);
          if (Number.isInteger(index) && keys[index]) rowErrors[keys[index]] = issue.message;
        }
        tableError = plannerError(reason);
      }
    } finally {
      busy = false;
    }
  }

  // 글로 붙여 넣기: the weekly drafts of a pasted timetable become rows; the others are left out with why.
  function takeDrafts(drafts: PlannerCommitmentDraft[]): { added: number; skipped: { title: string; reason: string }[] } {
    let added = 0;
    const skipped: { title: string; reason: string }[] = [];
    for (const draft of drafts) {
      const weekly = draft.rrule ? weeklyRepeat(draft.rrule, draft.date) : null;
      if (!weekly) { skipped.push({ title: draft.title, reason: '매주 반복하는 수업으로 읽지 못했습니다. 보강이나 시험이면 아래 시험과 보강에서 넣어 주세요.' }); continue; }
      if (!draft.start_at || !draft.end_at) { skipped.push({ title: draft.title, reason: '시각이 없어 표에 넣지 않았습니다. 수업 추가로 넣어 주세요.' }); continue; }
      const from = zonedParts(Date.parse(draft.start_at), draft.time_zone);
      const to = zonedParts(Date.parse(draft.end_at), draft.time_zone);
      const end = to.date === from.date ? to.time : to.date === addDays(from.date, 1) && to.time === '00:00' ? '24:00' : null;
      if (!end) { skipped.push({ title: draft.title, reason: '하루를 넘기는 수업은 표에 넣을 수 없습니다.' }); continue; }
      const days = [...new Set(weekly.days)].sort((a, b) => a - b);
      const title = draft.title.trim().slice(0, 200);
      if (rows.some((row) => row.title.trim() === title && row.weekdays.join() === days.join() && row.start === from.time && row.end === end)) {
        skipped.push({ title: draft.title, reason: '같은 수업이 이미 표에 있습니다.' });
        continue;
      }
      if (rows.length >= MAX_ROWS) { skipped.push({ title: draft.title, reason: '시간표에는 수업을 60줄까지 넣을 수 있습니다.' }); continue; }
      rows.push(newRow({ title, weekdays: days, start: from.time, end }));
      added += 1;
    }
    if (added) { tableError = ''; tableFeedback = ''; }
    return { added, skipped };
  }

  async function closePaste() {
    pasting = false;
    await tick();
    document.getElementById('timetable-paste')?.focus();
  }

  // ---- 시험과 보강 ----

  function openDialog(commitment: PlannerCommitment | null, kind: PlannerCommitmentKind) {
    if (!current) return;
    examFeedback = '';
    examError = '';
    const date = today >= current.start_date && today <= current.end_date ? today : current.start_date;
    dialog = { commitment, kind, date };
  }

  async function dialogClosed(outcome: CommitmentOutcome | null) {
    dialog = null;
    if (!outcome || !current) return;
    examFeedback = outcome.feedback ?? '';
    examError = outcome.error ?? '';
    const id = current.id;
    try { await readTerm(id); }
    catch (reason) { examError = plannerError(reason); }
    await tick();
    if (!document.activeElement || document.activeElement === document.body) document.getElementById('semester-exam-add')?.focus();
  }

  function itemLabel(item: PlannerCommitment): string {
    const time = blockTime(item.start_at, item.end_at, item.time_zone, clock.format);
    return dayLabel(time.date) + ' ' + time.time;
  }

  // ---- 학기 기능 ----

  // On an account's device the 과부하 주 switch is the account's overload check.
  async function toggleServerOverload() {
    if (!checks?.on_server || busy) return;
    busy = true;
    switchError = '';
    try {
      checks = await saveServerChecks({ overloadCheck: !checks.overload_check });
    } catch (reason) {
      switchError = deviceSyncError(reason);
      checks = await readServerChecks();
    } finally {
      busy = false;
    }
  }

  // The three are saved together: the latest stored ones with this one changed, so another window's change stays.
  async function toggle(id: Switch) {
    if (!settings || busy) return;
    const value = !settings[id];
    busy = true;
    switchError = '';
    try {
      const stored = await invoke<PlannerSemesterSettings>('planner_get_semester_settings');
      settings = await invoke<PlannerSemesterSettings>('planner_save_semester_settings', { settings: { ...stored, [id]: value } });
    } catch (reason) {
      switchError = plannerError(reason);
      try { settings = await invoke<PlannerSemesterSettings>('planner_get_semester_settings'); } catch { /* The switch keeps what was last read. */ }
    } finally {
      busy = false;
    }
  }
</script>

<div id="semester-settings" aria-busy={loading || busy}>
  {#if !desktop}
    <p class="muted">학기는 데스크톱 앱에서 정할 수 있습니다.</p>
  {:else if loading}
    <p class="loading" role="status">학기를 불러오는 중입니다…</p>
  {:else if loadFailed}
    <p class="archive-error" role="alert">{termError || '학기를 불러오지 못했습니다.'}<button class="text-button" onclick={() => void load()}>다시 시도</button></p>
  {:else}
    {#if !planner}
      <p class="ai-caution semester-note" role="note">계획 확장 기능이 꺼져 있어 학기와 시간표를 바꿀 수 없습니다. 이미 넣은 수업은 계속 계획에서 시간을 비워 둡니다.<button class="text-button" onclick={onextensions}>확장 기능 설정 열기</button></p>
    {/if}

    <section id="semester-terms" aria-labelledby="semester-term-heading">
      <div class="settings-group-title"><h3 id="semester-term-heading" tabindex="-1">학기</h3><Hint label="학기">개강일부터 종강일까지입니다. 시간표의 수업은 개강일 뒤 첫 수업 요일부터 종강일까지 매주 시간을 비워 둡니다. 날짜를 바꾸면 그 학기의 수업이 모두 새 날짜를 따릅니다. 휴강이나 공휴일은 따로 빼지 않아, 그 시간은 계속 비워 둔 채로 계획합니다. 학기끼리는 날짜가 겹칠 수 없습니다.</Hint></div>
      {#if terms.length}
        <ul class="chip-list term-list" aria-label="학기 고르기">
          {#each terms as item (item.id)}
            <li><button class="term-chip" class:selected={item.id === selected} aria-pressed={item.id === selected} disabled={busy} onclick={() => void pick(item.id)}>{item.title}</button></li>
          {/each}
          <li><button class="term-chip term-new" id="semester-term-new" class:selected={selected === null} aria-pressed={selected === null} disabled={busy} onclick={() => void pick(null)}>+ 새 학기</button></li>
        </ul>
      {:else}
        <p class="muted semester-empty">아직 학기가 없습니다. 학기 이름과 개강일·종강일을 넣으면 시간표를 만들 수 있습니다.</p>
      {/if}
      {#if overlapping.length}<p class="ai-caution semester-note" role="note" id="semester-overlap">기간이 겹치는 학기가 있습니다: {overlapping.map((item) => `‘${item.title}’(${item.start_date} – ${item.end_date})`).join(', ')}. 이 기기에서는 겹치게 만들 수 없지만, 기기 동기화로 다른 기기에서 만든 학기를 받으면 생길 수 있습니다. 한 학기의 날짜를 고치거나 학기를 지워 주세요.</p>{/if}
      <form class="settings-group" novalidate aria-label={current ? current.title + ' 학기' : '새 학기'} onsubmit={(event) => { event.preventDefault(); void saveTerm(); }}>
        <div class="settings-row"><label class="row-label" for="semester-term-title-field">학기 이름</label><input id="semester-term-title-field" class="semester-input" bind:value={termForm.title} maxlength="40" disabled={busy} placeholder="예: 2026년 2학기" /></div>
        <div class="settings-row"><label class="row-label" for="semester-term-start">개강일</label><input id="semester-term-start" type="date" bind:value={termForm.start_date} disabled={busy} /></div>
        <div class="settings-row"><label class="row-label" for="semester-term-end">종강일</label><input id="semester-term-end" type="date" bind:value={termForm.end_date} min={termForm.start_date || undefined} disabled={busy} /></div>
        <div class="settings-row semester-actions">
          <span class="footnote">{termDays > 0 && termForm.end_date >= termForm.start_date ? termDays + '일 · ' + Math.ceil(termDays / 7) + '주' : '개강일과 종강일을 넣어 주세요.'}</span>
          {#if current}<button type="button" class="text-button danger" disabled={busy} onclick={() => void removeTerm()}>학기 삭제</button>{/if}
          <button class="button small" aria-disabled={busy || Boolean(termProblem) || !termChanged} onclick={(event) => { if (busy || termProblem || !termChanged) event.preventDefault(); }}>{current ? '학기 저장' : '학기 추가'}</button>
        </div>
      </form>
      {#if !current && suggestedTitle && !termForm.title.trim()}
        <p class="footnote semester-suggest">사이버캠퍼스의 지금 학기: {suggestedTitle}<button type="button" class="text-button" disabled={busy}
          onclick={() => { termForm.title = suggestedTitle; document.getElementById('semester-term-title-field')?.focus(); }}>이름으로 쓰기</button></p>
      {/if}
      {#if campus}<CampusTermDates start={termForm.start_date} end={termForm.end_date} disabled={busy}
        onpick={(field, day) => { termForm[field] = day; document.getElementById(field === 'start_date' ? 'semester-term-start' : 'semester-term-end')?.focus(); }} />{/if}
      {#if termChanged && termProblem && (current || termForm.title || termForm.start_date || termForm.end_date)}<p class="archive-error" role="alert">{termProblem}</p>{/if}
      {#if termError}<p class="archive-error" role="alert">{termError}</p>{/if}
      <p class="archive-feedback" role="status" aria-live="polite">{termFeedback}</p>
    </section>

    {#if current && timetable}
      <section id="semester-timetable" aria-labelledby="semester-timetable-heading">
        <div class="settings-group-title"><h3 id="semester-timetable-heading">시간표</h3><Hint label="시간표">매주 같은 요일·시각에 듣는 수업입니다. 요일마다 시각이 다르면 줄을 나눠 넣어 주세요. 시각은 {zone} 시간대로 읽습니다. 저장하면 수업마다 학기 동안 매주 반복하는 약속이 되어 계획이 그 시간을 비워 둡니다. 보강은 아래 시험과 보강에 넣습니다.</Hint></div>
        <div class="timetable-tools">
          <button class="button secondary small" id="timetable-add" disabled={busy || rows.length >= MAX_ROWS} onclick={() => void addRow()}>+ 수업 추가</button>
          {#if cybercampus && freshCourses.length}<button class="button secondary small" id="timetable-courses" disabled={busy || rows.length >= MAX_ROWS} onclick={() => void fillCourses()}>사이버캠퍼스 강좌 {freshCourses.length}개로 줄 만들기</button>{/if}
          {#if cybercampus && desktop && eclassLogin}<button class="button secondary small" id="timetable-eclass" aria-expanded={readingTimes} aria-controls={readingTimes ? 'timetable-eclass-panel' : undefined} disabled={busy || (!readingTimes && rows.length >= MAX_ROWS)}
            onclick={() => { readingTimes = !readingTimes; }}>사이버캠퍼스에서 시간 읽기</button>{/if}
          {#if capture}<button class="button secondary small" id="timetable-paste" aria-expanded={pasting} aria-controls={pasting ? 'planner-capture-timetable-panel' : undefined} disabled={busy}
            onclick={() => { if (pasting) void closePaste(); else pasting = true; }}>글로 붙여 넣기</button>{/if}
        </div>
        {#if readingTimes && cybercampus && desktop}
          <CybercampusTimetable lines={rows} room={MAX_ROWS - rows.length} {zone} locked={busy} onadd={(made) => void takeTimes(made)} onclose={() => { readingTimes = false; document.getElementById('timetable-eclass')?.focus(); }} onsettings={oncybercampus ?? onextensions} />
        {/if}
        {#if pasting && capture}
          <PlannerCapture kind="timetable" {zone} locked={busy} onadded={() => {}} ontimetable={takeDrafts} {onassistant} onclose={() => void closePaste()} />
        {/if}
        {#if !rows.length}<p class="muted semester-empty">시간표에 수업이 없습니다. + 수업 추가로 매주 듣는 수업을 넣어 주세요.</p>{/if}
        {#if rows.length}
          <ol class="settings-group timetable" aria-labelledby="semester-timetable-heading">
            {#each rows as row, index (row.key)}
              {@const problem = problems[index]}
              {@const name = row.title.trim() || (index + 1) + '번째 수업'}
              {@const meta = [row.course_key ? '사이버캠퍼스 강좌' : '', meets(row), row.id ? '' : '저장 전'].filter(Boolean)}
              <li class="timetable-row" id={'timetable-row-' + row.key} aria-label={name}>
                <label class="timetable-field timetable-title"><span class="field-label">과목</span><input id={'timetable-title-' + row.key} class="semester-input" bind:value={row.title} maxlength="200" disabled={busy} placeholder="예: 자료구조" /></label>
                <div class="timetable-field"><span class="field-label" aria-hidden="true">요일</span>
                  <div class="weekday-toggles" role="group" aria-label={name + ' 요일'}>{#each weekdays as day (day.iso)}<button type="button" disabled={busy} class:selected={row.weekdays.includes(day.iso)} aria-pressed={row.weekdays.includes(day.iso)} aria-label={day.label} onclick={() => toggleDay(row, day.iso)}>{day.label.slice(0, 1)}</button>{/each}</div>
                </div>
                <div class="timetable-field"><span class="field-label" aria-hidden="true">시작</span><TimeField value={row.start} label={name + ' 시작 시각'} optional={row.start === null} disabled={busy} onchange={(value) => setStart(row, value)} /></div>
                <div class="timetable-field"><span class="field-label" aria-hidden="true">끝</span><TimeField value={row.end} label={name + ' 끝나는 시각'} optional={row.end === null} endOfDay disabled={busy} onchange={(value) => { row.end = value; }} /></div>
                <label class="timetable-field timetable-place"><span class="field-label">장소 (선택)</span><input class="semester-input" bind:value={row.location} maxlength="60" disabled={busy} placeholder="예: 정하상관 301호" /></label>
                <p class="footnote timetable-meta">{#each meta as part, at (part)}{#if at}{' · '}{/if}<span class:timetable-tag={part === '사이버캠퍼스 강좌'}>{part}</span>{/each}</p>
                <button type="button" class="text-button danger timetable-remove" disabled={busy} aria-label={name + ' 줄 삭제'} onclick={() => removeRow(row)}>삭제</button>
                {#if problem && (attempted || row.id || row.title || row.weekdays.length)}<p class="archive-error timetable-problem">{problem}</p>{/if}
                {#if rowErrors[row.key]}<p class="archive-error timetable-problem" role="alert">{rowErrors[row.key]}</p>{/if}
              </li>
            {/each}
          </ol>
        {/if}
        <div class="timetable-foot">
          <span class="footnote">{dirty ? '저장하지 않은 변경이 있습니다.' : rows.length ? '수업 ' + rows.length + '개' : ''}</span>
          {#if dirty}<button type="button" class="text-button" disabled={busy} onclick={revert}>되돌리기</button>{/if}
          <button type="button" class="button small" id="timetable-save" aria-disabled={busy || !dirty} onclick={() => void saveTimetable()}>시간표 저장</button>
        </div>
        {#if tableError}<p class="archive-error" role="alert">{tableError}</p>{/if}
        <p class="archive-feedback" role="status" aria-live="polite">{tableFeedback}</p>
        {#if classConflicts}
          {#key classConflicts.key}
            <BlockConflicts commitmentIds={classConflicts.ids} initial={classConflicts.conflicts} {zone} against="시간표의 수업과" onmessage={(message) => (conflictMessage = message)} />
          {/key}
          <p class="archive-feedback" role="status" aria-live="polite">{conflictMessage}</p>
        {/if}
      </section>

      <section id="semester-exams" aria-labelledby="semester-exam-heading">
        <div class="settings-group-title"><h3 id="semester-exam-heading">시험과 보강</h3><Hint label="시험과 보강">이 학기의 시험과, 한 번뿐인 보강 수업입니다. 계획은 이 시간에 블록을 잡지 않습니다. 시험은 과목 이름으로 넣어 두면 시험 준비에서 과목마다 공부 계획을 세울 수 있습니다.</Hint></div>
        {#if !others.length}<p class="muted semester-empty">이 학기에 넣은 시험이나 보강이 없습니다.</p>{/if}
        <div class="settings-group">
          {#if others.length}
            <div class="settings-row chip-row">
              <span class="row-label" id="semester-exam-list">{exams.length ? '시험 ' + exams.length + '개' : '보강'}{#if exams.length && others.length > exams.length}{' · '}보강 {others.length - exams.length}개{/if}</span>
              <ul class="chip-list" aria-labelledby="semester-exam-list">
                {#each others as item (item.id)}
                  <li><button class="term-chip exam-chip" aria-label={(item.kind === 'exam' ? '시험' : '보강') + ' ' + itemLabel(item) + ' ' + item.title + (item.location ? ', ' + item.location : '')} disabled={busy} onclick={() => openDialog(item, item.kind)}>
                    <span class="exam-kind">{item.kind === 'exam' ? '시험' : '보강'}</span> <span class="exam-time">{itemLabel(item)}</span> <span class="exam-name">{item.title}</span>
                  </button></li>
                {/each}
              </ul>
            </div>
          {/if}
          <div class="settings-row semester-adds">
            <button class="term-chip term-new" id="semester-exam-add" disabled={busy} onclick={() => openDialog(null, 'exam')}>+ 시험 추가</button>
            <button class="term-chip term-new" id="semester-makeup-add" disabled={busy} onclick={() => openDialog(null, 'class')}>+ 보강 추가</button>
            {#if onexamprep && settings?.exam_prep && exams.some((item) => Date.parse(item.start_at) > Date.now())}<button class="button secondary small" id="semester-exam-prep" disabled={busy} onclick={() => current && onexamprep({ term: { id: current.id, title: current.title } })}>시험 준비</button>{/if}
          </div>
        </div>
        {#if examError}<p class="archive-error" role="alert">{examError}</p>{/if}
        <p class="archive-feedback" role="status" aria-live="polite">{examFeedback}</p>
      </section>
    {/if}

    {#if settings}
      <section id="semester-switches" aria-labelledby="semester-switch-heading">
        <div class="settings-group-title"><h3 id="semester-switch-heading">학기 기능</h3></div>
        <div class="settings-group">
          {#each switches as item (item.id)}
            {#if item.id === 'overload_alerts' && checks?.on_server}
              <div class="settings-row"><span class="row-label">{item.label}<Hint label={item.label}>Rhythm 계정에서는 계정 서버가 매일 앞으로 4주 가운데 할 일이 가용 시간보다 많을 것 같은 가장 이른 주를 하루에 한 번 찾아 서버 알림을 켠 휴대폰에 알립니다. 서버 알림을 받지 않는 기기는 동기화된 계획으로 같은 주를 직접 알립니다. 알림을 누르면 캘린더의 학기 보기에서 그 주가 열립니다.</Hint><span class="row-detail" id="overload-on-server">{overloadOnServerText(checks)}</span></span><button class="switch" class:on={checks.overload_check} role="switch" aria-checked={checks.overload_check} aria-label={item.label} aria-describedby="overload-on-server" disabled={busy} onclick={() => void toggleServerOverload()}><span></span></button></div>
            {:else}
            <div class="settings-row"><span class="row-label">{item.label}<Hint label={item.label}>{item.hint}</Hint></span><button class="switch" class:on={settings[item.id]} role="switch" aria-checked={settings[item.id]} aria-label={item.label} disabled={busy} onclick={() => void toggle(item.id)}><span></span></button></div>
            {/if}
          {/each}
        </div>
        {#if switchError}<p class="archive-error" role="alert">{switchError}</p>{/if}
      </section>
    {/if}
  {/if}
</div>

{#if dialog && current}<CommitmentDialog commitment={dialog.commitment} date={dialog.date} {zone} semester kind={dialog.kind} term={current.id} onclose={(outcome) => void dialogClosed(outcome)} />{/if}

<style>
  #semester-settings .archive-feedback:empty { display: none; }
  .semester-note { display: block; margin: 0 0 12px; font-size: 12.5px; line-height: 1.6; word-break: keep-all; }
  .semester-note .text-button { margin-left: 6px; }
  .semester-empty { margin: 0 0 8px 4px; word-break: keep-all; }
  .semester-suggest { margin: 6px 0 0 4px; }
  .semester-suggest .text-button { margin-left: 8px; }
  .term-list { margin: 0 0 10px 4px; }
  .term-chip {
    display: inline-flex;
    align-items: baseline;
    gap: 4px;
    min-height: 26px;
    max-width: 100%;
    padding: 2px 11px;
    border: 1px solid var(--line-strong);
    border-radius: 13px;
    background: var(--surface);
    font-size: 12px;
    color: var(--text);
    text-align: left;
  }
  .term-chip.selected { border-color: var(--accent); background: var(--soft); color: var(--accent); font-weight: 600; }
  .term-chip:hover:not(:disabled) { border-color: var(--accent); color: var(--accent); }
  .term-chip.term-new { border-style: dashed; background: transparent; color: var(--secondary); white-space: nowrap; }
  .term-chip.term-new.selected { border-style: solid; color: var(--accent); }
  .semester-input { min-width: 0; font: inherit; font-size: 13px; color: var(--text); background: var(--field); border: 1px solid var(--line-strong); border-radius: 6px; padding: 4px 8px; }
  .settings-row > .semester-input { flex: 0 1 240px; }
  #semester-terms input[type=date] { font: inherit; font-size: 13px; color: var(--text); background: var(--field); border: 1px solid var(--line-strong); border-radius: 6px; padding: 3px 8px; }
  .semester-actions { flex-wrap: wrap; justify-content: flex-end; gap: 6px 12px; }
  .semester-actions .footnote { margin-right: auto; }
  .timetable-tools { display: flex; flex-wrap: wrap; gap: 6px; margin: 0 0 10px 4px; }
  .timetable-tools + :global(.capture) { margin-bottom: 10px; }
  .timetable { padding: 0; }
  .timetable-row { display: flex; flex-wrap: wrap; align-items: flex-end; gap: 8px 14px; padding: 10px 14px; }
  .timetable-row + .timetable-row { border-top: 1px solid var(--line); }
  .timetable-field { display: grid; gap: 4px; min-width: 0; justify-items: start; }
  .timetable-field .field-label { margin: 0; color: var(--secondary); }
  .timetable-field .semester-input { width: 100%; }
  .timetable-title { flex: 1 1 180px; }
  .timetable-place { flex: 1 1 140px; }
  .timetable-remove { align-self: center; }
  /* The first and last class day, with the row's 삭제 at the end of the same line. */
  .timetable-meta { flex: 1 1 240px; margin: 0; align-self: center; }
  .timetable-tag { color: var(--accent); font-weight: 600; }
  .timetable-problem { flex-basis: 100%; margin: 0; }
  .timetable-foot { display: flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: 6px 12px; margin-top: 10px; }
  .timetable-foot .footnote { margin-right: auto; }
  .weekday-toggles { display: flex; flex-wrap: wrap; gap: 4px; }
  .weekday-toggles button { width: 30px; height: 26px; border: 1px solid var(--line-strong); border-radius: 6px; background: var(--surface); font-size: 12px; color: var(--secondary); }
  .weekday-toggles button.selected { border-color: var(--accent); background: var(--soft); color: var(--accent); font-weight: 600; }
  .exam-kind { font-weight: 600; color: var(--accent); }
  .exam-time { flex: none; font-variant-numeric: tabular-nums; color: var(--secondary); }
  .exam-name { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .semester-adds { flex-wrap: wrap; gap: 6px; min-height: 0; }
  /* A date ("12월 14일 (월)") is wider than a weekday. */
  #semester-exams .chip-row > .row-label { flex-basis: 136px; }
  @media (max-width: 640px) {
    #semester-exams .chip-row > .row-label { flex-basis: 100%; }
  }
  /* The phone (PHASE6-PLAN §2.1–2.2): chips, fields and weekdays a thumb's size, text two steps up. */
  :global(:root[data-form=phone]) .semester-note { font-size: 14px; }
  :global(:root[data-form=phone]) .term-chip { min-height: 44px; padding: 4px 16px; border-radius: 22px; align-items: center; font-size: 15px; }
  :global(:root[data-form=phone]) .semester-input, :global(:root[data-form=phone]) #semester-terms input[type=date] { min-height: 44px; font-size: 15px; }
  :global(:root[data-form=phone]) .settings-row > .semester-input { flex: 1 1 100%; }
  :global(:root[data-form=phone]) .weekday-toggles { gap: 6px; }
  :global(:root[data-form=phone]) .weekday-toggles button { width: 44px; height: 44px; font-size: 15px; }
</style>
