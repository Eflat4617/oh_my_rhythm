<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { PlannerAvailability, PlannerAvailabilityException, PlannerAvailabilityPut, PlannerAvailabilityRule } from './types';
  import { clock } from './clock.svelte';
  import { clockOf, dayLabel, durationLabel, isStale, minutesOf, plannerError, weekdays, windowRange, zonedParts } from './planner';
  import Hint from './Hint.svelte';
  import PlannerCommitments from './PlannerCommitments.svelte';
  import Popover from './Popover.svelte';
  import { isAndroid } from './platform';
  import TimeField from './TimeField.svelte';

  // 설정 › 계획: the weekly hours a plan may use, the days that differ from
  // them, the daily focus limit, the break rule, the estimate a plan
  // reserves time for and, after them, the appointments of the next 14 days.
  // Each change replaces the whole availability with the version last read; a
  // stale version reads it again. The windows' kind and
  // the day's bounds are sent back as read: the scheduler uses neither.
  // `compact` (the setup flow) shows only the weekly hours, with the time zone in their explanation.
  // `semester`: the 학기 extension is on, so the 약속 dialog offers kinds, terms and places.
  let { desktop, compact = false, semester = false }: { desktop: boolean; compact?: boolean; semester?: boolean } = $props();
  const maxRules = 50;
  const limitChoices = [60, 90, 120, 150, 180, 240, 300, 360, 420, 480, 600, 720];
  const estimates: { id: 'p50' | 'p90'; label: string }[] = [{ id: 'p50', label: '보통' }, { id: 'p90', label: '넉넉하게' }];
  // 0 turns the break rule off.
  const breakAfterChoices = [0, 30, 45, 60, 90, 120, 150, 180, 240];
  const breakChoices = [5, 10, 15, 20, 30, 45, 60];
  const maxExceptions = 400;
  // A day exception as the editor offers it: off all day, off for a time, or extra time.
  type ExceptionChoice = 'off' | 'part' | 'extra';
  const exceptionChoices: { id: ExceptionChoice; label: string }[] = [
    { id: 'off', label: '하루 쉼' }, { id: 'part', label: '일부 쉼' }, { id: 'extra', label: '시간 추가' },
  ];

  let data = $state<PlannerAvailability | null>(null);
  let loading = $state(true);
  let loadFailed = $state(false);
  let busy = $state(false);
  let error = $state('');
  let notice = $state('');
  // Bumped after a failed save so controls that hold their own value show the stored one again.
  let revision = $state(0);
  // The window editor: `index` is the edited rule in `data.rules`, or null for a new window on `days`.
  let editing = $state<{ id: string; index: number | null; weekday: number } | null>(null);
  let days = $state<number[]>([]);
  let start = $state('09:00');
  let end = $state('18:00');
  let editorError = $state('');
  // The exception editor: `index` is the edited exception in `data.exceptions`, or null for a new one.
  let exceptionEditing = $state<{ id: string; index: number | null } | null>(null);
  let exceptionDate = $state('');
  let exceptionChoice = $state<ExceptionChoice>('off');
  let exceptionStart = $state('09:00');
  let exceptionEnd = $state('18:00');

  let windows = $derived(weekdays.map((day) => ({
    ...day,
    items: (data?.rules ?? []).map((rule, index) => ({ rule, index })).filter((item) => item.rule.weekday === day.iso),
  })));
  let limits = $derived(data ? withStored(limitChoices, data.prefs.max_daily_focus_min) : limitChoices);
  let breakAfters = $derived(data ? withStored(breakAfterChoices, data.prefs.break_after_min) : breakAfterChoices);
  let breaks = $derived(data ? withStored(breakChoices, data.prefs.break_min) : breakChoices);
  // Today in the planner's zone: earlier exceptions no longer shape a plan, so the list leaves them out.
  let today = $derived(data ? zonedParts(Date.now(), data.time_zone).date : '');
  let exceptionDays = $derived.by(() => {
    const days = new Map<string, { exception: PlannerAvailabilityException; index: number }[]>();
    (data?.exceptions ?? []).forEach((exception, index) => {
      if (exception.date >= today) days.set(exception.date, [...days.get(exception.date) ?? [], { exception, index }]);
    });
    return [...days].sort(([a], [b]) => a.localeCompare(b)).map(([date, items]) => ({ date, items }));
  });
  let pastExceptions = $derived((data?.exceptions ?? []).filter((exception) => exception.date < today).length);
  let problem = $derived.by(() => {
    if (!editing || !data) return '';
    const from = minutesOf(start);
    const to = minutesOf(end);
    if (to <= from) return '끝나는 시각은 시작 시각보다 늦어야 합니다.';
    const index = editing.index;
    const overlaps = days.some((weekday) => data!.rules.some((rule, other) => other !== index && rule.weekday === weekday
      && minutesOf(rule.start_local) < to && from < minutesOf(rule.end_local)));
    if (overlaps) return '같은 요일의 다른 시간과 겹칩니다.';
    if (index === null && data.rules.length + days.length > maxRules) return `주간 시간은 ${maxRules}개까지 정할 수 있습니다.`;
    return '';
  });
  let exceptionProblem = $derived.by(() => {
    if (!exceptionEditing || !data) return '';
    if (!exceptionDate) return '날짜를 골라 주세요.';
    if (exceptionDate < today) return '지난 날짜에는 정할 수 없습니다.';
    const whole = exceptionChoice === 'off';
    const from = minutesOf(exceptionStart);
    const to = minutesOf(exceptionEnd);
    if (!whole && to <= from) return '끝나는 시각은 시작 시각보다 늦어야 합니다.';
    const index = exceptionEditing.index;
    const others = data.exceptions.filter((exception, other) => other !== index && exception.date === exceptionDate);
    // A day off all day takes the day's other exceptions with it, so the two never share a date.
    if (whole && others.length) return '이날의 다른 예외를 지운 뒤 하루 쉼으로 정해 주세요.';
    if (others.some(allDay)) return '이날은 이미 하루 쉬는 날로 정해 두었습니다.';
    if (others.some((exception) => exception.start_local !== null && exception.end_local !== null
      && minutesOf(exception.start_local) < to && from < minutesOf(exception.end_local))) return '같은 날의 다른 시간과 겹칩니다.';
    if (index === null && data.exceptions.length >= maxExceptions) return `날짜별 예외는 ${maxExceptions}개까지 정할 수 있습니다.`;
    return '';
  });

  onMount(() => { if (desktop) void refresh(); else loading = false; });

  async function refresh() {
    loading = !data;
    try {
      data = await invoke<PlannerAvailability>('planner_get_availability');
      loadFailed = false;
    } catch {
      loadFailed = !data;
      error = '가용 시간을 불러오지 못했습니다. 잠시 뒤 다시 시도해 주세요.';
    } finally { loading = false; }
  }

  async function retry() {
    error = '';
    await refresh();
  }

  // The choices of a select, with a stored value the list lacks put in its place.
  function withStored(choices: number[], stored: number): number[] {
    return choices.includes(stored) ? choices : [...choices, stored].sort((a, b) => a - b);
  }

  function allDay(exception: PlannerAvailabilityException): boolean {
    return exception.kind === 'off' && exception.start_local === null && exception.end_local === null;
  }

  // "하루 쉼", "쉼 오전 9:00–오후 12:00" or "추가 오후 7:00–오후 10:00". An off day with only one
  // end (never written here) holds no time the scheduler reads.
  function exceptionText(exception: PlannerAvailabilityException): string {
    if (allDay(exception)) return '하루 쉼';
    const range = exception.start_local !== null && exception.end_local !== null
      ? windowRange({ start_local: exception.start_local, end_local: exception.end_local }, clock.format) : '시각 확인 필요';
    return `${exception.kind === 'off' ? '쉼' : '추가'} ${range}`;
  }

  // "12월 25일 (금)", with the year when it is not this one.
  function dateLabel(date: string): string {
    return date.slice(0, 4) === today.slice(0, 4) ? dayLabel(date) : `${date.slice(0, 4)}년 ${dayLabel(date)}`;
  }

  function payload(changes: Partial<PlannerAvailabilityPut>): PlannerAvailabilityPut {
    const { version: _, ...current } = data!;
    return { ...current, ...changes };
  }

  async function save(changes: Partial<PlannerAvailabilityPut>, success: string): Promise<boolean> {
    if (!data || busy) return false;
    busy = true;
    error = '';
    notice = '';
    editorError = '';
    try {
      data = await invoke<PlannerAvailability>('planner_put_availability', { availability: payload(changes), expectedVersion: data.version });
      notice = success;
      return true;
    } catch (reason) {
      revision += 1;
      if (isStale(reason)) {
        closeEditor();
        closeExceptionEditor();
        error = '그사이 다른 곳에서 가용 시간이 바뀌어 최신 내용을 다시 불러왔습니다. 확인한 뒤 다시 바꿔 주세요.';
        await refresh();
      } else if (editing || exceptionEditing) editorError = plannerError(reason);
      else error = plannerError(reason);
      return false;
    } finally { busy = false; }
  }

  // A new window starts as 9:00–18:00, or the three hours after the day's last window when those are taken.
  function freeWindow(weekday: number): [string, string] {
    const taken = (data?.rules ?? []).filter((rule) => rule.weekday === weekday).map((rule) => [minutesOf(rule.start_local), minutesOf(rule.end_local)]);
    if (!taken.some(([from, to]) => from < 18 * 60 && 9 * 60 < to)) return ['09:00', '18:00'];
    const after = Math.max(...taken.map(([, to]) => to));
    return after < 24 * 60 ? [clockOf(after), clockOf(Math.min(after + 180, 24 * 60))] : ['09:00', '18:00'];
  }

  function openEditor(id: string, weekday: number, index: number | null) {
    editing = { id, index, weekday };
    editorError = '';
    days = [weekday];
    const rule = index === null ? null : data?.rules[index];
    [start, end] = rule ? [rule.start_local, rule.end_local] : freeWindow(weekday);
  }

  function closeEditor() {
    if (editing) document.getElementById(editing.id)?.hidePopover();
    editing = null;
  }

  function toggleDay(weekday: number) {
    days = days.includes(weekday) ? days.filter((day) => day !== weekday) : [...days, weekday].sort((a, b) => a - b);
  }

  async function saveWindow() {
    if (!editing || !data || problem || !days.length) return;
    const index = editing.index;
    const rules: PlannerAvailabilityRule[] = index === null
      ? [...data.rules, ...days.map((weekday) => ({ weekday, start_local: start, end_local: end, kind: 'work' as const }))]
      // The kind is kept as stored; the scheduler treats work and focus windows alike.
      : data.rules.map((rule, other) => other === index ? { ...rule, start_local: start, end_local: end } : rule);
    if (await save({ rules }, '가용 시간을 저장했습니다.')) closeEditor();
  }

  async function removeWindow() {
    if (!editing || editing.index === null || !data) return;
    const { index, weekday } = editing;
    if (await save({ rules: data.rules.filter((_, other) => other !== index) }, '가용 시간을 지웠습니다.')) {
      closeEditor();
      await tick();
      document.getElementById(`availability-add-${weekday}`)?.focus();
    }
  }

  function openExceptionEditor(id: string, index: number | null) {
    exceptionEditing = { id, index };
    editorError = '';
    const exception = index === null ? null : data?.exceptions[index];
    exceptionDate = exception?.date ?? today;
    exceptionChoice = !exception || allDay(exception) ? 'off' : exception.kind === 'extra' ? 'extra' : 'part';
    exceptionStart = exception?.start_local ?? '09:00';
    exceptionEnd = exception?.end_local ?? (minutesOf(exceptionStart) < 18 * 60 ? '18:00' : '24:00');
  }

  function closeExceptionEditor() {
    if (exceptionEditing) document.getElementById(exceptionEditing.id)?.hidePopover();
    exceptionEditing = null;
  }

  async function saveException() {
    if (!exceptionEditing || !data || exceptionProblem) return;
    const whole = exceptionChoice === 'off';
    const next: PlannerAvailabilityException = {
      date: exceptionDate, kind: exceptionChoice === 'extra' ? 'extra' : 'off',
      start_local: whole ? null : exceptionStart, end_local: whole ? null : exceptionEnd,
    };
    const index = exceptionEditing.index;
    const exceptions = index === null ? [...data.exceptions, next] : data.exceptions.map((exception, other) => other === index ? next : exception);
    if (!await save({ exceptions }, '날짜별 예외를 저장했습니다.')) return;
    closeExceptionEditor();
    if (index === null) return;
    // A changed exception may move to another day's row: focus follows it there.
    await tick();
    const moved = data.exceptions.findIndex((exception) => exception.date === next.date && exception.kind === next.kind
      && exception.start_local === next.start_local && exception.end_local === next.end_local);
    document.querySelector<HTMLElement>(`[popovertarget="availability-exception-${moved}"]`)?.focus();
  }

  async function removeException() {
    if (!exceptionEditing || exceptionEditing.index === null || !data) return;
    const index = exceptionEditing.index;
    if (await save({ exceptions: data.exceptions.filter((_, other) => other !== index) }, '날짜별 예외를 지웠습니다.')) {
      closeExceptionEditor();
      await tick();
      document.getElementById('availability-exception-add')?.focus();
    }
  }

  async function clearPastExceptions() {
    if (!data) return;
    if (await save({ exceptions: data.exceptions.filter((exception) => exception.date >= today) }, '지난 날짜의 예외를 지웠습니다.')) {
      await tick();
      document.getElementById('availability-exception-add')?.focus();
    }
  }
</script>

{#snippet editor(label: string, existing: boolean)}
  <p class="popover-title">{label}</p>
  {#if !existing}
    <div class="popover-field">요일<div class="weekday-toggles" role="group" aria-label="요일">{#each weekdays as day (day.iso)}<button type="button" class:selected={days.includes(day.iso)} aria-pressed={days.includes(day.iso)} aria-label={day.label} onclick={() => toggleDay(day.iso)}>{day.label.slice(0, 1)}</button>{/each}</div></div>
  {/if}
  <div class="popover-field">시작<TimeField value={start} label="시작 시각" onchange={(value) => { if (value) start = value; }} /></div>
  <div class="popover-field">끝<TimeField value={end} label="끝나는 시각" endOfDay onchange={(value) => { if (value) end = value; }} /></div>
  {#if problem}<p class="archive-error" role="alert">{problem}</p>{/if}
  {#if editorError}<p class="archive-error" role="alert">{editorError}</p>{/if}
  <div class="popover-actions">
    <button class="button small" disabled={busy || Boolean(problem) || !days.length} onclick={() => void saveWindow()}>저장</button>
    {#if existing}<button class="text-button danger" disabled={busy} onclick={() => void removeWindow()}>삭제</button>{/if}
  </div>
{/snippet}

{#snippet exceptionEditor(label: string, existing: boolean)}
  <p class="popover-title">{label}</p>
  <label class="popover-field">날짜<input type="date" min={today} value={exceptionDate} oninput={(event) => { exceptionDate = event.currentTarget.value; }} /></label>
  <div class="popover-field">종류<div class="segmented" role="group" aria-label="종류">{#each exceptionChoices as option (option.id)}<button type="button" class:selected={exceptionChoice === option.id} aria-pressed={exceptionChoice === option.id} onclick={() => { exceptionChoice = option.id; }}>{option.label}</button>{/each}</div></div>
  <!-- Always drawn, so the editor keeps its height (a popover is placed when it opens); a whole day off has no times. -->
  <div class="popover-field">시작<TimeField value={exceptionStart} label="시작 시각" disabled={exceptionChoice === 'off'} onchange={(value) => { if (value) exceptionStart = value; }} /></div>
  <div class="popover-field">끝<TimeField value={exceptionEnd} label="끝나는 시각" endOfDay disabled={exceptionChoice === 'off'} onchange={(value) => { if (value) exceptionEnd = value; }} /></div>
  {#if exceptionProblem}<p class="archive-error" role="alert">{exceptionProblem}</p>{/if}
  {#if editorError}<p class="archive-error" role="alert">{editorError}</p>{/if}
  <div class="popover-actions">
    <button class="button small" disabled={busy || Boolean(exceptionProblem)} onclick={() => void saveException()}>저장</button>
    {#if existing}<button class="text-button danger" disabled={busy} onclick={() => void removeException()}>삭제</button>{/if}
  </div>
{/snippet}

<div id="planner-settings" class="availability-settings" aria-busy={loading || busy}>
  {#if error}<p role="alert" class="archive-error">{error}{#if loadFailed}<button class="text-button" disabled={loading} onclick={() => void retry()}>다시 시도</button>{/if}</p>{/if}
  <p class="archive-feedback" role="status" aria-live="polite">{notice}</p>
  {#if !desktop}
    <p class="muted">가용 시간은 데스크톱 앱에서 정할 수 있습니다.</p>
  {:else if loading}
    <p class="loading" role="status">가용 시간을 불러오는 중입니다…</p>
  {:else if data}
    <div class="settings-group-title"><h3 id="availability-title">가용 시간</h3><Hint label="가용 시간">계획은 이 시간 안에서만 할 일의 블록을 잡습니다. 매주 같은 요일에 반복되고, {compact ? `${data.time_zone} 시간대` : '아래 시간대'}의 시각으로 읽습니다. {compact ? '수업 시간은 계획이 알지 못하니 수업과 겹치지 않게 정해 주세요.' : '수업처럼 정해진 시간은 아래 약속으로 더하면 계획이 비워 둡니다.'}</Hint></div>
    {#if !data.rules.length}<p class="muted availability-empty">아직 정한 시간이 없어 계획을 세울 수 없습니다. 요일의 + 추가로 계획에 쓸 시간을 더해 주세요.</p>{/if}
    <div class="settings-group" role="group" aria-labelledby="availability-title">
      {#each windows as day (day.iso)}
        <div class="settings-row chip-row">
          <span class="row-label" id={`availability-day-${day.iso}`}>{day.label}</span>
          <ul class="chip-list" aria-labelledby={`availability-day-${day.iso}`}>
            {#each day.items as { rule, index } (`${index}:${rule.start_local}-${rule.end_local}`)}
              {@const id = `availability-window-${index}`}
              {@const range = windowRange(rule, clock.format)}
              <li>
                <button class="window-chip" popovertarget={id} aria-label={`${day.label} ${range} 수정`} disabled={busy} onclick={() => openEditor(id, day.iso, index)}>{range}</button>
                <Popover sheet={isAndroid} {id} label={`${day.label} ${range} 수정`} onclose={() => { if (editing?.id === id) editing = null; }}>
                  {#if editing?.id === id}{@render editor(`${day.label} 시간 수정`, true)}{/if}
                </Popover>
              </li>
            {/each}
            <li>
              <button class="window-add" id={`availability-add-${day.iso}`} popovertarget={`availability-new-${day.iso}`} aria-label={`${day.label} 시간 추가`} disabled={busy || data.rules.length >= maxRules} onclick={() => openEditor(`availability-new-${day.iso}`, day.iso, null)}>+ 추가</button>
              <Popover sheet={isAndroid} id={`availability-new-${day.iso}`} label={`${day.label} 시간 추가`} onclose={() => { if (editing?.id === `availability-new-${day.iso}`) editing = null; }}>
                {#if editing?.id === `availability-new-${day.iso}`}{@render editor('시간 추가', false)}{/if}
              </Popover>
            </li>
          </ul>
        </div>
      {/each}
    </div>

    {#if !compact}{#key revision}
      <div class="settings-group availability-prefs">
        <div class="settings-row"><span class="row-label"><label for="daily-focus-limit">하루 집중 한도</label><Hint label="하루 집중 한도">하루에 잡는 블록 시간의 합이 이 값을 넘지 않습니다.</Hint></span><select id="daily-focus-limit" value={data.prefs.max_daily_focus_min} disabled={busy} onchange={(event) => void save({ prefs: { ...data!.prefs, max_daily_focus_min: Number(event.currentTarget.value) } }, '하루 집중 한도를 저장했습니다.')}>{#each limits as minutes}<option value={minutes}>{durationLabel(minutes)}</option>{/each}</select></div>
        <div class="settings-row"><span class="row-label"><label for="break-after">연속 집중 한도</label><Hint label="연속 집중 한도">쉬지 않고 이어서 집중하는 시간이 이 값을 넘지 않게 블록 사이에 쉬는 시간을 둡니다. 블록 하나도 이보다 길게 잡지 않습니다.</Hint></span><select id="break-after" value={data.prefs.break_after_min} disabled={busy} onchange={(event) => void save({ prefs: { ...data!.prefs, break_after_min: Number(event.currentTarget.value) } }, '연속 집중 한도를 저장했습니다.')}>{#each breakAfters as minutes}<option value={minutes}>{minutes ? durationLabel(minutes) : '제한 없음'}</option>{/each}</select></div>
        <div class="settings-row"><span class="row-label"><label for="break-length">쉬는 시간</label><Hint label="쉬는 시간">연속 집중 한도를 채운 뒤 다음 블록까지 비워 두는 시간입니다. 이보다 짧게 떨어진 블록은 이어서 집중한 것으로 셉니다. 연속 집중 한도가 제한 없음이면 쓰지 않습니다.</Hint></span><select id="break-length" value={data.prefs.break_min} disabled={busy || !data.prefs.break_after_min} onchange={(event) => void save({ prefs: { ...data!.prefs, break_min: Number(event.currentTarget.value) } }, '쉬는 시간을 저장했습니다.')}>{#each breaks as minutes}<option value={minutes}>{durationLabel(minutes)}</option>{/each}</select></div>
        <div class="settings-row"><span class="row-label">추정 기준<Hint label="추정 기준">계획이 할 일마다 잡아 두는 시간입니다. 보통은 추정의 중간값만큼 잡아 절반쯤은 이보다 오래 걸립니다. 넉넉하게는 열에 아홉은 그 안에 끝날 만큼 잡습니다.</Hint></span><div class="segmented" role="group" aria-label="추정 기준">{#each estimates as option (option.id)}<button disabled={busy} class:selected={data.prefs.risk_level === option.id} aria-pressed={data.prefs.risk_level === option.id} onclick={() => { if (data && data.prefs.risk_level !== option.id) void save({ prefs: { ...data.prefs, risk_level: option.id } }, '추정 기준을 저장했습니다.'); }}>{option.label}</button>{/each}</div></div>
        <div class="settings-row"><span class="row-label">시간대<Hint label="시간대">가용 시간과 할 일의 마감 날짜를 이 시간대로 읽습니다. 처음 열 때 이 기기의 시간대로 정했고, 지금은 바꿀 수 없습니다.</Hint></span><span class="value">{data.time_zone}</span></div>
      </div>
    {/key}

      <div class="settings-group-title"><h3 id="exceptions-title">날짜별 예외</h3><Hint label="날짜별 예외">주간 시간과 다른 날을 정합니다. 하루 쉼은 그날 블록을 잡지 않고, 일부 쉼은 정한 시간만 뺍니다. 시간 추가는 그날만 정한 시간을 더 씁니다. 날짜와 시각은 위 시간대로 읽고, 지난 날짜는 계획에 쓰이지 않아 목록에서 뺍니다.</Hint></div>
      {#if !exceptionDays.length}<p class="muted availability-empty">주간 시간과 다르게 정한 날이 없습니다.</p>{/if}
      <div class="settings-group" role="group" aria-labelledby="exceptions-title">
        {#each exceptionDays as day (day.date)}
          {@const label = dateLabel(day.date)}
          <div class="settings-row chip-row exception-row">
            <span class="row-label" id={`exception-day-${day.date}`}>{label}</span>
            <ul class="chip-list" aria-labelledby={`exception-day-${day.date}`}>
              {#each day.items as { exception, index } (`${index}:${exception.kind}:${exception.start_local}-${exception.end_local}`)}
                {@const id = `availability-exception-${index}`}
                {@const text = exceptionText(exception)}
                <li>
                  <button class="window-chip" class:off={exception.kind === 'off'} popovertarget={id} aria-label={`${label} ${text} 수정`} disabled={busy} onclick={() => openExceptionEditor(id, index)}>{text}</button>
                  <Popover sheet={isAndroid} {id} label={`${label} ${text} 수정`} onclose={() => { if (exceptionEditing?.id === id) exceptionEditing = null; }}>
                    {#if exceptionEditing?.id === id}{@render exceptionEditor(`${label} 예외 수정`, true)}{/if}
                  </Popover>
                </li>
              {/each}
            </ul>
          </div>
        {/each}
        {#if pastExceptions}
          <div class="settings-row"><span class="row-label">지난 날짜 {pastExceptions}개</span><button class="text-button" disabled={busy} aria-label={`지난 날짜의 예외 ${pastExceptions}개 지우기`} onclick={() => void clearPastExceptions()}>지우기</button></div>
        {/if}
        <div class="settings-row exception-add">
          <button class="window-add" id="availability-exception-add" popovertarget="availability-exception-new" aria-label="날짜별 예외 추가" disabled={busy || data.exceptions.length >= maxExceptions} onclick={() => openExceptionEditor('availability-exception-new', null)}>+ 날짜 추가</button>
          <Popover sheet={isAndroid} id="availability-exception-new" label="날짜별 예외 추가" onclose={() => { if (exceptionEditing?.id === 'availability-exception-new') exceptionEditing = null; }}>
            {#if exceptionEditing?.id === 'availability-exception-new'}{@render exceptionEditor('날짜별 예외 추가', false)}{/if}
          </Popover>
        </div>
      </div>
    {/if}
  {/if}
</div>
<!-- Its own region after the hours; an appointment write moves the hours' version, so the pane reads it again. -->
{#if desktop && !compact && data}<PlannerCommitments zone={data.time_zone} {semester} onchange={() => void refresh()} />{/if}

<style>
  .availability-empty { margin: 0 0 8px 4px; }
  .window-chip, .window-add {
    min-height: 26px;
    padding: 2px 11px;
    border: 1px solid var(--line-strong);
    border-radius: 13px;
    background: var(--surface);
    font-size: 12px;
    font-variant-numeric: tabular-nums;
    color: var(--text);
    white-space: nowrap;
  }
  .window-chip:hover:not(:disabled), .window-chip:has(+ :global(.popover:popover-open)) {
    border-color: var(--accent);
    color: var(--accent);
  }
  .window-add {
    border-style: dashed;
    background: transparent;
    color: var(--secondary);
  }
  .window-add:hover:not(:disabled), .window-add:has(+ :global(.popover:popover-open)) {
    border-color: var(--accent);
    color: var(--accent);
  }
  .availability-prefs { margin-top: 26px; }
  .window-chip.off { color: var(--secondary); }
  .exception-add { min-height: 0; }
  /* A date ("2027년 12월 31일 (금)") is wider than a weekday. */
  .exception-row > .row-label { flex-basis: 136px; }
  @media (max-width: 640px) {
    .exception-row > .row-label { flex-basis: 100%; }
  }
  .weekday-toggles {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .weekday-toggles button {
    width: 30px;
    height: 26px;
    border: 1px solid var(--line-strong);
    border-radius: 6px;
    background: var(--surface);
    font-size: 12px;
    color: var(--secondary);
  }
  .weekday-toggles button.selected {
    border-color: var(--accent);
    background: var(--soft);
    color: var(--accent);
    font-weight: 600;
  }
  /* The phone (PHASE6-PLAN §2.1–2.2): chips, weekdays and text a thumb's size, two steps up. */
  :global(:root[data-form=phone]) .window-chip, :global(:root[data-form=phone]) .window-add { min-height: 44px; padding: 4px 16px; border-radius: 22px; font-size: 15px; }
  :global(:root[data-form=phone]) .availability-empty { font-size: 14px; }
  :global(:root[data-form=phone]) .weekday-toggles { gap: 6px; }
  :global(:root[data-form=phone]) .weekday-toggles button { width: 44px; height: 44px; font-size: 15px; }
</style>
