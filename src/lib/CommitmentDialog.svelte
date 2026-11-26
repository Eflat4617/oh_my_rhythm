<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { PlannerBlockConflict, PlannerCommitment, PlannerCommitmentCreate, PlannerCommitmentDraft, PlannerCommitmentKind, PlannerCommitmentPatch, PlannerTerm, PlannerTimetable } from './types';
  import { confirmAction } from './confirm';
  import { addDays, blockConflicts, dayLabel, firstWeekday, isoWeekday, minutesOf, plannerError, plannerErrorCode, repeatLabel, weekdays, weeklyRepeat, weeklyRule, zonedInstant, zonedParts, type CommitmentOutcome } from './planner';
  import BlockConflicts from './BlockConflicts.svelte';
  import SheetClose from './SheetClose.svelte';
  import TimeField from './TimeField.svelte';

  // 약속 (PHASE3-PLAN §2.9): the modal dialog the calendar and 설정 › 계획 open
  // to add an appointment, or to change or delete one. An appointment is a
  // time the planner leaves free: once, or every week on the chosen days until
  // an optional last day. A change applies to every occurrence (the series
  // has no per-occurrence exceptions), so the dates and times shown are the
  // first occurrence's, on the wall clock of the appointment's own zone. A
  // rule this dialog does not edit stays as it is (직접 지정한 반복) unless the
  // user picks 반복 없음 or 매주. One imported from Google Calendar is shown
  // read-only. The outcome goes to `onclose`: null when nothing was written.
  // A 말로 적기 draft (`seed`) opens it as a new appointment filled in from the
  // draft; one the note gave no time asks for it, starting from 9 to 10.
  // While the 학기 extension is on (`semester`, DECISIONS D38) it also sets the
  // kind (약속, 수업 or 시험), the term of a class (required) or an exam, and the
  // place; a class or an exam happens once here (a weekly class is a row of
  // 설정 › 학기's timetable), and its title is the course, whose Cybercampus key
  // follows when it names a course of the term's timetable. A timetable class
  // keeps its weekdays, times and term (the timetable owns them) whatever the
  // switch: only its title, place and course change here. Saved over blocks of
  // plans in force, it stays open to say so and offer each plan's 다시 맞추기
  // (DECISIONS D47); closing it then hands on the save's outcome.
  let { commitment, date, zone, seed = null, semester = false, kind: kindGiven = 'appointment', term: termGiven = null, onclose }: {
    // The appointment to change, or null to add one.
    commitment: PlannerCommitment | null;
    // A new appointment's day.
    date: string;
    // The planner's zone, which a new appointment takes.
    zone: string;
    // A new appointment as 말로 적기 read it: its title, zone, day and repeat, and its times when the note gave them.
    seed?: PlannerCommitmentDraft | null;
    // The 학기 extension is on: the kind, the term and the place are shown.
    semester?: boolean;
    // A new one's kind and term (설정 › 학기's 시험 추가 and 보강 추가).
    kind?: PlannerCommitmentKind;
    term?: string | null;
    onclose: (outcome: CommitmentOutcome | null) => void;
  } = $props();

  type Repeat = 'none' | 'weekly' | 'custom';
  interface Form { title: string; day: string; start: string; end: string; repeat: Repeat; days: number[]; until: string; kind: PlannerCommitmentKind; term: string; location: string }
  const nouns: Record<PlannerCommitmentKind, string> = { appointment: '약속', class: '수업', exam: '시험' };
  const kinds: [PlannerCommitmentKind, string][] = [['appointment', '약속'], ['class', '수업'], ['exam', '시험']];
  const STALE = '그사이 다른 곳에서 약속이 바뀌어 최신 내용을 다시 불러왔습니다. 확인한 뒤 다시 고쳐 주세요.';
  const GONE = '이 약속은 그사이 다른 곳에서 삭제되었습니다.';

  // The appointment as it was opened: later prop changes do not reach an open dialog.
  const existing = untrack(() => commitment);
  const seeded = existing ? null : untrack(() => seed);
  const tz = existing?.time_zone ?? seeded?.time_zone ?? untrack(() => zone);
  const readOnly = existing?.source === 'google';
  const opened = untrack(() => existing ? formOf(existing, date) : seeded ? seedForm(seeded) : formOf(null, date));
  // The rule 직접 지정한 반복 keeps.
  const rule = existing?.rrule ?? seeded?.rrule ?? null;
  // A row of a term's timetable: its time, repetition, kind and term are the timetable's.
  const timetableClass = existing?.kind === 'class' && existing.rrule !== null;
  // A draft without times: the times are asked for.
  const untimed = Boolean(seeded && !seeded.start_at);
  // Whole days from the first day to the one the end falls on; kept when the times change.
  const span = opened.span;

  let dialog: HTMLDialogElement;
  let form = $state<Form>(structuredClone(opened.form));
  let busy = $state(false);
  let error = $state('');
  let opener: HTMLElement | null = null;
  let closing = false;
  // The live terms, and the courses of the chosen term's timetable (the title suggestions), while 학기 is on.
  let terms = $state<PlannerTerm[]>([]);
  let courses = $state<{ title: string; course_key: string | null }[]>([]);
  let coursesOf = '';
  // Saved over blocks of plans in force: the save's outcome, the appointment and the plans.
  let saved = $state<{ outcome: CommitmentOutcome; id: string; conflicts: PlannerBlockConflict[] } | null>(null);
  let savedMessage = $state('');
  let savedHeading = $state<HTMLElement | null>(null);

  let noun = $derived(nouns[form.kind]);
  let once = $derived(form.kind !== 'appointment' && !timetableClass);
  // A class or an exam written here happens once.
  let repeat = $derived<Repeat>(once ? 'none' : form.repeat);
  // Whether the weekdays were picked: until then a weekly appointment repeats on
  // its first day's weekday, so changing the day moves it (an opened weekly
  // appointment's days are its rule's).
  let daysPicked = opened.form.repeat === 'weekly';

  // A weekly appointment starts on the first chosen weekday on or after the day picked.
  let first = $derived(repeat === 'weekly' && form.days.length ? firstWeekday(form.day, form.days) : form.day);
  let problem = $derived.by(() => {
    if (semester && form.kind === 'class' && !form.term) return terms.length ? '수업은 학기를 골라야 합니다.' : '수업을 넣으려면 설정 › 학기에서 학기를 먼저 만들어 주세요.';
    if (!/^\d{4}-\d{2}-\d{2}$/.test(form.day)) return '날짜를 골라 주세요.';
    if (span === 0 && minutesOf(form.end) <= minutesOf(form.start)) return '끝나는 시각은 시작 시각보다 늦어야 합니다.';
    if (repeat === 'weekly') {
      if (!form.days.length) return '반복할 요일을 하나 이상 골라 주세요.';
      if (form.until && form.until < first) return '반복이 끝나는 날은 첫 약속 날짜보다 앞설 수 없습니다.';
    }
    return '';
  });
  let repeatChoices = $derived<[Repeat, string][]>(opened.form.repeat === 'custom'
    ? [['none', '반복 없음'], ['weekly', '매주'], ['custom', '직접 지정한 반복']] : [['none', '반복 없음'], ['weekly', '매주']]);

  onMount(() => {
    opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    dialog.showModal();
    void tick().then(() => (readOnly ? dialog.querySelector<HTMLElement>('.commitment-foot .button')
      : untimed ? dialog.querySelector<HTMLElement>('.commitment-start button, .commitment-start select')
      : document.getElementById('commitment-title'))?.focus());
    if (semester && !readOnly) void loadTerms();
  });

  async function loadTerms() {
    try {
      terms = await invoke<PlannerTerm[]>('planner_list_terms');
    } catch {
      // Without the list a class cannot be given its term: the problem line says so.
      return;
    }
    if (form.kind !== 'appointment' && !form.term) form.term = termOf(form.day);
    void loadCourses(form.term);
  }

  // The course names of a term's timetable, for the title field to suggest.
  async function loadCourses(term: string) {
    coursesOf = term;
    if (!term) { courses = []; return; }
    try {
      const timetable = await invoke<PlannerTimetable>('planner_get_timetable', { termId: term });
      if (coursesOf !== term) return;
      const seen = new Set<string>();
      courses = timetable.rows.filter((row) => !seen.has(row.title) && Boolean(seen.add(row.title))).map((row) => ({ title: row.title, course_key: row.course_key }));
    } catch {
      if (coursesOf === term) courses = [];
    }
  }

  // The term a day falls in, or the first one; '' without terms.
  function termOf(day: string): string {
    return (terms.find((item) => item.start_date <= day && day <= item.end_date) ?? terms[0])?.id ?? '';
  }

  function setKind(kind: PlannerCommitmentKind) {
    if (timetableClass || form.kind === kind) return;
    form.kind = kind;
    if (kind === 'appointment') form.term = '';
    else if (!form.term) form.term = termOf(form.day);
    void loadCourses(form.term);
  }

  // The form of an appointment, or of a new one on `day` (9 to 10 o'clock). An end at
  // the next midnight reads as 24:00 of the day before it.
  function formOf(item: (Pick<PlannerCommitment, 'title' | 'start_at' | 'end_at' | 'time_zone' | 'rrule'> & Partial<Pick<PlannerCommitment, 'kind' | 'term_id' | 'location'>>) | null, day: string): { form: Form; span: number } {
    if (!item) return { form: { title: '', day, start: '09:00', end: '10:00', repeat: 'none', days: [isoWeekday(day)], until: '', kind: kindGiven, term: kindGiven === 'appointment' ? '' : termGiven ?? '', location: '' }, span: 0 };
    const start = zonedParts(Date.parse(item.start_at), item.time_zone);
    let end = zonedParts(Date.parse(item.end_at), item.time_zone);
    if (end.time === '00:00' && end.date > start.date) end = { date: addDays(end.date, -1), time: '24:00' };
    const span = Math.max(0, Math.round((Date.parse(end.date) - Date.parse(start.date)) / 86_400_000));
    const weekly = item.rrule === null ? null : weeklyRepeat(item.rrule, start.date);
    const repeat: Repeat = item.rrule === null ? 'none' : weekly ? 'weekly' : 'custom';
    return {
      form: {
        title: item.title, day: start.date, start: start.time, end: end.time, repeat, days: weekly?.days ?? [isoWeekday(start.date)], until: weekly?.until ?? '',
        kind: item.kind ?? 'appointment', term: item.term_id ?? '', location: item.location ?? '',
      },
      span,
    };
  }

  // The form of a 말로 적기 draft: as an appointment when it has times, else on its day from 9 to 10.
  function seedForm(draft: PlannerCommitmentDraft): { form: Form; span: number } {
    if (draft.start_at && draft.end_at) return formOf({ ...draft, start_at: draft.start_at, end_at: draft.end_at }, draft.date);
    const weekly = draft.rrule === null ? null : weeklyRepeat(draft.rrule, draft.date);
    const repeat: Repeat = draft.rrule === null ? 'none' : weekly ? 'weekly' : 'custom';
    return { form: { title: draft.title, day: draft.date, start: '09:00', end: '10:00', repeat, days: weekly?.days ?? [isoWeekday(draft.date)], until: weekly?.until ?? '', kind: 'appointment', term: '', location: '' }, span: 0 };
  }

  function setStart(value: string | null) {
    if (!value) return;
    // The end keeps its distance from the start while it can, never past the end of the day.
    if (span === 0) {
      const length = Math.max(5, minutesOf(form.end) - minutesOf(form.start));
      const end = Math.min(minutesOf(value) + length, 1440);
      if (end > minutesOf(value)) form.end = `${String(Math.floor(end / 60)).padStart(2, '0')}:${String(end % 60).padStart(2, '0')}`;
    }
    form.start = value;
  }

  function setRepeat(repeat: Repeat) {
    if (repeat === 'weekly' && (!form.days.length || !daysPicked)) form.days = [isoWeekday(form.day)];
    form.repeat = repeat;
  }

  function setDay(day: string) {
    if (!daysPicked && /^\d{4}-\d{2}-\d{2}$/.test(day)) form.days = [isoWeekday(day)];
  }

  function toggleDay(day: number) {
    daysPicked = true;
    form.days = form.days.includes(day) ? form.days.filter((item) => item !== day) : [...form.days, day].sort((a, b) => a - b);
  }

  // A save made: close with its outcome, unless the appointment lies over blocks of plans in force.
  async function after(id: string, outcome: CommitmentOutcome) {
    const conflicts = await blockConflicts([id]);
    if (closing) return;
    if (!conflicts.length) { close(outcome); return; }
    saved = { outcome, id, conflicts };
    await tick();
    savedHeading?.focus();
  }

  function close(outcome: CommitmentOutcome | null) {
    if (closing || (busy && outcome === null)) return;
    closing = true;
    dialog.close();
    if (opener?.isConnected) opener.focus();
    onclose(outcome);
  }

  // A write that cannot stand: a stale or vanished appointment closes the dialog and the opener reads again.
  // A term deleted meanwhile is not the appointment's: the dialog stays and reads the terms again.
  function fail(reason: unknown) {
    const code = plannerErrorCode(reason);
    if (code === 'version_conflict') close({ error: STALE });
    else if (code === 'not_found' && /학기/.test(plannerError(reason))) { error = plannerError(reason); if (semester) void loadTerms(); }
    else if (code === 'not_found') close({ error: existing?.kind === 'class' || existing?.kind === 'exam' ? `이 ${nouns[existing.kind]}은 그사이 다른 곳에서 삭제되었습니다.` : GONE });
    else if (code === 'illegal_transition') close({ error: plannerError(reason) });
    else error = plannerError(reason);
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    const title = form.title.trim();
    if (busy || readOnly || problem || !title) return;
    const repeatChanged = repeat !== opened.form.repeat
      || (repeat === 'weekly' && (form.days.join() !== opened.form.days.join() || form.until !== opened.form.until));
    if (existing && JSON.stringify({ ...form, title }) === JSON.stringify(opened.form)) { close(null); return; }
    const day = first;
    const start_at = zonedInstant(day, form.start, tz);
    const end_at = form.end === '24:00' ? zonedInstant(addDays(day, span + 1), '00:00', tz) : zonedInstant(addDays(day, span), form.end, tz);
    const rrule = repeat === 'weekly' ? weeklyRule({ days: form.days, until: form.until || null }) : repeat === 'none' ? null : rule;
    const kind = form.kind;
    const term = kind === 'appointment' ? null : form.term || null;
    const location = form.location.trim() || null;
    // The course of the term's timetable the title names; a course of another term, or none for an appointment, goes.
    const course = kind === 'appointment' ? null : courses.find((item) => item.title === title && item.course_key)?.course_key ?? null;
    busy = true;
    error = '';
    try {
      if (!existing) {
        const created: PlannerCommitmentCreate = { title, start_at, end_at, time_zone: tz };
        if (rrule) created.rrule = rrule;
        if (semester) {
          if (kind !== 'appointment') created.kind = kind;
          if (term) created.term_id = term;
          if (course) created.course_key = course;
          if (location) created.location = location;
        }
        const made = await invoke<PlannerCommitment>('planner_create_commitment', { commitment: created });
        await after(made.id, { feedback: `${nouns[kind]}을 추가했습니다.`, date: rrule ? undefined : day });
        return;
      }
      // Only what changed is sent: an empty patch would still be a new version.
      const patch: PlannerCommitmentPatch = {};
      if (title !== existing.title) patch.title = title;
      if (!timetableClass) {
        if (Date.parse(start_at) !== Date.parse(existing.start_at)) patch.start_at = start_at;
        if (Date.parse(end_at) !== Date.parse(existing.end_at)) patch.end_at = end_at;
        if (repeatChanged) patch.rrule = rrule;
      }
      if (semester) {
        if (kind !== (existing.kind ?? 'appointment')) patch.kind = kind;
        if (term !== (existing.term_id ?? null)) patch.term_id = term;
        if (location !== (existing.location ?? null)) patch.location = location;
        if (course && course !== existing.course_key) patch.course_key = course;
        else if (existing.course_key && (kind === 'appointment' || term !== (existing.term_id ?? null))) patch.course_key = null;
      }
      if (!Object.keys(patch).length) { busy = false; close(null); return; }
      await invoke<PlannerCommitment>('planner_update_commitment', { id: existing.id, patch, expectedVersion: existing.version });
      await after(existing.id, { feedback: `${nouns[kind]}을 고쳤습니다.`, date: rrule || timetableClass ? undefined : day });
    } catch (reason) {
      fail(reason);
    } finally {
      busy = false;
    }
  }

  async function remove() {
    if (!existing || busy) return;
    let confirmed = false;
    const what = nouns[existing.kind ?? 'appointment'];
    const message = timetableClass ? `'${existing.title}' 수업을 삭제할까요? 매주 반복되는 수업이 모두 삭제되고 시간표에서도 빠집니다.`
      : existing.rrule ? `'${existing.title}' ${what}을 삭제할까요? 반복되는 ${what}이 모두 삭제됩니다.` : `'${existing.title}' ${what}을 삭제할까요?`;
    try { confirmed = await confirmAction(message, '삭제'); }
    catch { error = '확인 창을 열지 못해 삭제하지 않았습니다.'; return; }
    if (!confirmed || closing) return;
    busy = true;
    error = '';
    try {
      await invoke('planner_delete_commitment', { id: existing.id, expectedVersion: existing.version });
      close({ feedback: `${what}을 삭제했습니다.` });
    } catch (reason) {
      fail(reason);
    } finally {
      busy = false;
    }
  }
</script>

<!-- Escape stops here so a reader or page behind does not close with it. Without a user activation
     the browser may close the dialog without a cancelable cancel event: it reopens and closes the same way. -->
<dialog bind:this={dialog} class="commitment-dialog sheet" aria-labelledby="commitment-dialog-title" aria-busy={busy}
  oncancel={(event) => { event.preventDefault(); close(saved?.outcome ?? null); }}
  onclose={() => { if (!closing) { dialog.showModal(); close(saved?.outcome ?? null); } }}
  onkeydown={(event) => { if (event.key === 'Escape') event.stopPropagation(); }}>
  {#if saved}
    <div class="commitment-form">
      <header class="commitment-head sheet-head"><h2 id="commitment-dialog-title" bind:this={savedHeading} tabindex="-1">{existing ? `${noun} 고치기` : `${noun} 추가`}</h2><SheetClose onclick={() => close(saved?.outcome ?? null)} /></header>
      <div class="commitment-body sheet-body">
        <p class="commitment-saved" role="status">{saved.outcome.feedback}</p>
        <BlockConflicts commitmentIds={[saved.id]} initial={saved.conflicts} {zone} against={`이 ${noun}과`} onmessage={(message) => (savedMessage = message)} />
        <p class="archive-feedback commitment-note" role="status" aria-live="polite">{savedMessage}</p>
      </div>
      <footer class="commitment-foot sheet-foot">
        <span class="commitment-spacer"></span>
        <button type="button" class="button small sheet-dismiss" onclick={() => close(saved?.outcome ?? null)}>닫기</button>
      </footer>
    </div>
  {:else}
  <form class="commitment-form" novalidate onsubmit={submit}>
    <header class="commitment-head sheet-head"><h2 id="commitment-dialog-title">{readOnly ? `${noun} 보기` : existing ? `${noun} 고치기` : `${noun} 추가`}</h2><SheetClose disabled={busy} onclick={() => close(null)} /></header>
    <div class="commitment-body sheet-body">
      {#if readOnly}<p class="ai-caution commitment-note" role="note">Google 캘린더에서 가져온 약속은 여기서 바꾸거나 지울 수 없습니다.</p>{/if}
      {#if untimed}<p class="ai-caution commitment-note" role="note">메모에 시각이 없었습니다. 시작과 끝 시각을 정한 뒤 추가해 주세요.</p>{/if}
      {#if timetableClass}<p class="footnote commitment-note" role="note">시간표의 수업입니다({repeatLabel(existing?.rrule ?? null, opened.form.day)}). 요일·시각과 학기는 설정 › 학기의 시간표에서 바꾸고, 여기서는 과목 이름{semester ? '과 장소' : ''}만 고칠 수 있습니다.</p>{/if}
      {#if semester && !readOnly}
        <div class="commitment-field"><span class="field-label" aria-hidden="true">종류</span>
          <div class="segmented" role="group" aria-label="종류">{#each kinds as [id, text] (id)}<button type="button" disabled={busy || timetableClass} class:selected={form.kind === id} aria-pressed={form.kind === id} onclick={() => setKind(id)}>{text}</button>{/each}</div>
        </div>
      {/if}
      <label class="commitment-field"><span class="field-label">{form.kind === 'appointment' ? '제목' : '과목'}</span><input id="commitment-title" bind:value={form.title} maxlength="200" disabled={readOnly || busy}
        list={semester && form.kind !== 'appointment' && courses.length ? 'commitment-courses' : undefined} placeholder={form.kind === 'appointment' ? '예: 동아리 회의' : '예: 자료구조'} /></label>
      {#if semester && form.kind !== 'appointment' && courses.length}<datalist id="commitment-courses">{#each courses as course (course.title)}<option value={course.title}></option>{/each}</datalist>{/if}
      {#if semester && form.kind !== 'appointment' && !readOnly}
        <div class="commitment-field"><label class="field-label" for="commitment-term">학기</label>
          <select id="commitment-term" bind:value={form.term} disabled={busy || timetableClass} onchange={() => void loadCourses(form.term)}>
            {#if form.kind === 'exam'}<option value="">학기 없음</option>{:else if !form.term}<option value="" disabled>학기 고르기</option>{/if}
            {#each terms as item (item.id)}<option value={item.id}>{item.title}</option>{/each}
          </select></div>
      {/if}
      {#if semester && !readOnly}<label class="commitment-field"><span class="field-label">장소 (선택)</span><input bind:value={form.location} maxlength="60" disabled={busy} placeholder="예: 정하상관 301호" /></label>{/if}
      <label class="commitment-field"><span class="field-label">{repeat === 'none' ? '날짜' : '시작 날짜'}</span><input type="date" bind:value={form.day} oninput={(event) => setDay(event.currentTarget.value)} disabled={readOnly || busy || timetableClass} /></label>
      <div class="commitment-row">
        <div class="commitment-field commitment-start"><span class="field-label" aria-hidden="true">시작</span><TimeField value={form.start} label="시작 시각" disabled={readOnly || busy || timetableClass} onchange={setStart} /></div>
        <div class="commitment-field"><span class="field-label" aria-hidden="true">끝</span><TimeField value={form.end} label="끝나는 시각" endOfDay disabled={readOnly || busy || timetableClass} onchange={(value) => { if (value) form.end = value; }} /></div>
      </div>
      {#if span}<p class="footnote commitment-note">시작한 날부터 {span}일 뒤에 끝나는 {noun}입니다.</p>{/if}
      {#if once}
        {#if form.kind === 'class'}<p class="footnote commitment-note">매주 듣는 수업은 설정 › 학기의 시간표에 넣습니다. 여기서는 보강처럼 한 번뿐인 수업을 넣습니다.</p>{/if}
      {:else if !timetableClass}
      <div class="commitment-field"><span class="field-label" aria-hidden="true">반복</span>
        <div class="segmented" role="group" aria-label="반복">{#each repeatChoices as [id, text] (id)}<button type="button" disabled={readOnly || busy} class:selected={form.repeat === id} aria-pressed={form.repeat === id} onclick={() => setRepeat(id)}>{text}</button>{/each}</div>
      </div>
      {/if}
      {#if repeat === 'weekly' && !timetableClass}
        <div class="commitment-row">
          <div class="commitment-field"><span class="field-label" aria-hidden="true">요일</span>
            <div class="weekday-toggles" role="group" aria-label="반복할 요일">{#each weekdays as day (day.iso)}<button type="button" disabled={readOnly || busy} class:selected={form.days.includes(day.iso)} aria-pressed={form.days.includes(day.iso)} aria-label={day.label} onclick={() => toggleDay(day.iso)}>{day.label.slice(0, 1)}</button>{/each}</div>
          </div>
          <label class="commitment-field"><span class="field-label">끝 날짜 (선택)</span><input type="date" bind:value={form.until} min={first} disabled={readOnly || busy} /></label>
        </div>
        {#if form.days.length && first !== form.day}<p class="footnote commitment-note">첫 약속은 {dayLabel(first)}입니다.</p>{/if}
      {:else if repeat === 'custom'}
        <p class="footnote commitment-note">다른 곳에서 정한 반복 규칙입니다. 반복 없음이나 매주로 바꾸지 않으면 그대로 둡니다.</p>
      {/if}
      {#if existing?.rrule && !readOnly && !timetableClass && repeat !== 'none'}<p class="footnote commitment-note">바꾼 내용은 반복되는 모든 약속에 적용됩니다.</p>{/if}
      {#if tz !== zone}<p class="footnote commitment-note">시각은 {tz} 시간대로 읽습니다.</p>{/if}
      {#if !readOnly && problem}<p class="archive-error commitment-note" role="alert">{problem}</p>{/if}
      {#if error}<p class="archive-error commitment-note" role="alert">{error}</p>{/if}
    </div>
    <footer class="commitment-foot sheet-foot">
      {#if existing && !readOnly}<button type="button" class="text-button danger" disabled={busy} onclick={() => void remove()}>삭제</button>{/if}
      <span class="commitment-spacer"></span>
      <button type="button" class="button secondary small sheet-dismiss" disabled={busy} onclick={() => close(null)}>{readOnly ? '닫기' : '취소'}</button>
      {#if !readOnly}<button class="button small" disabled={busy || Boolean(problem) || !form.title.trim()}>{existing ? '저장' : '추가'}</button>{/if}
    </footer>
  </form>
  {/if}
</dialog>

<style>
  .commitment-dialog { width: min(520px, calc(100vw - 32px)); max-width: none; max-height: calc(100vh - 48px); margin: auto; padding: 0; border: 1px solid var(--line-strong); border-radius: 10px; background: var(--surface); color: var(--text); box-shadow: 0 10px 32px rgb(0 0 0 / .14), 0 1px 3px rgb(0 0 0 / .08); }
  :global(:root[data-theme=dark]) .commitment-dialog { box-shadow: 0 10px 32px rgb(0 0 0 / .45), 0 1px 3px rgb(0 0 0 / .3); }
  .commitment-dialog[open] { display: flex; flex-direction: column; }
  .commitment-dialog::backdrop { background: rgb(0 0 0 / .28); }
  /* A basis of auto: WebKitGTK sizes a dialog of auto height by a 0% basis, folding it to its border. */
  .commitment-form { display: flex; flex-direction: column; flex: 1 1 auto; min-height: 0; }
  .commitment-head { padding: 18px 22px 12px; border-bottom: 1px solid var(--line); }
  .commitment-head h2 { font-size: 16px; font-weight: 700; }
  .commitment-body { display: grid; gap: 12px; align-content: start; min-height: 0; overflow-y: auto; padding: 16px 22px; }
  .commitment-row { display: flex; flex-wrap: wrap; gap: 10px 16px; align-items: flex-end; }
  .commitment-field { display: grid; gap: 4px; min-width: 0; justify-items: start; }
  .commitment-field .field-label { margin: 0; color: var(--secondary); }
  .commitment-field input { width: 100%; min-width: 0; font: inherit; font-size: 13px; color: var(--text); background: var(--field); border: 1px solid var(--line-strong); border-radius: 6px; padding: 4px 8px; }
  .commitment-field input[type=date] { width: auto; }
  .commitment-field select { max-width: 100%; font: inherit; font-size: 13px; color: var(--text); background: var(--field); border: 1px solid var(--line-strong); border-radius: 6px; padding: 3px 6px; }
  .commitment-note { margin: 0; font-size: 12px; line-height: 1.55; word-break: keep-all; }
  .commitment-note:empty { display: none; }
  .commitment-head h2:focus { outline: none; }
  .commitment-saved { margin: 0; font-size: 13px; font-weight: 600; }
  .commitment-foot { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; padding: 12px 22px; border-top: 1px solid var(--line); }
  .commitment-spacer { flex: 1; }
  .text-button.danger { color: var(--danger); }
  .weekday-toggles { display: flex; flex-wrap: wrap; gap: 4px; }
  .weekday-toggles button { width: 30px; height: 26px; border: 1px solid var(--line-strong); border-radius: 6px; background: var(--surface); font-size: 12px; color: var(--secondary); }
  .weekday-toggles button.selected { border-color: var(--accent); background: var(--soft); color: var(--accent); font-weight: 600; }
  /* The phone's sheet (app.css): text two steps up, and weekdays a thumb can hit. */
  :global(:root[data-form=phone]) .commitment-note { font-size: 13.5px; }
  :global(:root[data-form=phone]) .commitment-saved { font-size: 15px; }
  :global(:root[data-form=phone]) .weekday-toggles { gap: 6px; }
  :global(:root[data-form=phone]) .weekday-toggles button { width: 44px; height: 44px; font-size: 15px; }
</style>
