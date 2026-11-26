<script lang="ts">
  import { tick, untrack, type Snippet } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { PlannerCommitment, PlannerOverviewWeek, PlannerSemesterSettings, PlannerTerm, PlannerTermOverview, ServerChecks } from './types';
  import { overloadOnServerText, readServerChecks, saveServerChecks } from './server-checks';
  import { deviceSyncError } from './device-sync';
  import type { ExamPrepRequest } from './ExamPrepFlow.svelte';
  import { localDayKey } from './archive-format';
  import { addDays, durationLabel, plannerError, zonedParts } from './planner';
  import Hint from './Hint.svelte';
  import { fade } from './motion';

  // 학기 보기 (DECISIONS D42, PHASE4-PLAN §2.4): the calendar's second view, one row per week of a term
  // (or of the 16 weeks from this one without a term) with its load in words and numbers, what cannot be
  // turned into time counted apart, and the 과부하 주 알림 switch. A week opens the month view on it.
  let { desktop, selected = $bindable(), point = $bindable(''), settings, revision = 0, switcher, onmonth, onsettings, onexamprep, onsemester }: {
    desktop: boolean;
    // The calendar's selected day: the week holding it is marked, and pointing at a week selects its Monday.
    selected: string;
    // A week's Monday to show and focus once read (a clicked 과부하 주 alert); cleared once it was used.
    point?: string;
    // 설정 › 학기's switches as the calendar last read them.
    settings: PlannerSemesterSettings;
    // App's count of planner writes: the loads are read again when it moves.
    revision?: number;
    // The calendar's 달 | 학기 control, shown in this view's toolbar.
    switcher: Snippet;
    // Shows the month view on a day.
    onmonth: (day: string) => void;
    // The switches after this view saved them (or read them again after a refusal).
    onsettings: (settings: PlannerSemesterSettings) => void;
    // Opens 시험 준비 on one exam; set while the planner is on.
    onexamprep?: (request: ExamPrepRequest) => void;
    // Opens 설정 › 학기.
    onsemester?: () => void;
  } = $props();

  // The bar's scale runs to 150 %, so a week over its time still shows by how much.
  const SCALE = 1.5;
  let terms = $state<PlannerTerm[]>([]);
  // The term picked in the select; null shows the term today falls in, else the 16 weeks from this one.
  let chosen = $state<string | null>(null);
  let overview = $state<PlannerTermOverview | null>(null);
  // The shown term's exams, for 시험 준비 on their week.
  let exams = $state<PlannerCommitment[]>([]);
  let loading = $state(false);
  let error = $state('');
  let saving = $state(false);
  let switchError = $state('');
  // A Rhythm 계정's device: the box is the account's overload check (서버가 확인합니다, C36).
  let checks = $state<ServerChecks | null>(null);
  // Past weeks fold away while weeks remain ahead, so the weeks still to come lead.
  let showPast = $state(false);
  let now = $state(Date.now());
  let request = 0;

  $effect(() => {
    void revision;
    const term = chosen;
    if (desktop) untrack(() => void load(term));
  });
  $effect(() => {
    void revision;
    if (desktop) untrack(() => void readServerChecks().then((value) => { checks = value; }));
  });
  $effect(() => {
    const target = point;
    if (!target || !overview || loading) return;
    untrack(() => void pointAt(target));
  });

  async function load(term: string | null) {
    const current = ++request;
    loading = true;
    try {
      const [list, read] = await Promise.all([
        invoke<PlannerTerm[]>('planner_list_terms'),
        invoke<PlannerTermOverview>('planner_term_overview', term ? { termId: term } : {}),
      ]);
      // The exams only add 시험 준비 to their week; without them the counts still stand.
      const listed = read.term ? await invoke<PlannerCommitment[]>('planner_list_term_commitments', { termId: read.term.id }).catch(() => []) : [];
      if (current !== request) return;
      terms = list;
      overview = read;
      exams = listed.filter((item) => item.kind === 'exam');
      now = Date.now();
      error = '';
    } catch (reason) {
      if (current === request) error = plannerError(reason);
    } finally {
      if (current === request) loading = false;
    }
  }

  // Shows the week holding `target`: in this view, in the term holding it, or else in the month view.
  async function pointAt(target: string) {
    const shown = overview?.weeks.find((week) => week.start <= target && target <= week.end);
    if (shown) {
      point = '';
      selected = target;
      if (shown.phase === 'past') showPast = true;
      await tick();
      const row = document.getElementById(`term-week-${shown.start}`);
      row?.scrollIntoView({ block: 'center' });
      row?.focus({ preventScroll: true });
      return;
    }
    const owner = terms.find((term) => term.start_date <= addDays(target, 6) && target <= term.end_date);
    if (owner && chosen !== owner.id) {
      chosen = owner.id;
      return;
    }
    point = '';
    onmonth(target);
  }

  async function setAlerts(box: HTMLInputElement) {
    const enabled = box.checked;
    if (saving) return;
    if (checks?.on_server) {
      saving = true;
      switchError = '';
      try {
        checks = await saveServerChecks({ overloadCheck: enabled });
      } catch (reason) {
        switchError = deviceSyncError(reason);
        checks = await readServerChecks();
      } finally {
        saving = false;
        box.checked = checks?.overload_check ?? enabled;
      }
      return;
    }
    saving = true;
    switchError = '';
    try {
      // Saved over the latest stored three, as 설정 › 학기 saves each switch.
      const stored = await invoke<PlannerSemesterSettings>('planner_get_semester_settings');
      onsettings(await invoke<PlannerSemesterSettings>('planner_save_semester_settings', { settings: { ...stored, overload_alerts: enabled } }));
    } catch (reason) {
      switchError = plannerError(reason);
      try { onsettings(await invoke<PlannerSemesterSettings>('planner_get_semester_settings')); } catch { /* The box keeps what was last read. */ }
    } finally {
      saving = false;
      // A refused change leaves the box as stored, even when the value read again is the one it had.
      box.checked = settings.overload_alerts;
    }
  }

  let today = $derived(localDayKey(new Date(now)));
  // The option for the 16 weeks exists only while no term holds today: otherwise the default is that term.
  let todayTerm = $derived(terms.find((term) => term.start_date <= today && today <= term.end_date) ?? null);
  let title = $derived(overview?.term?.title ?? `앞으로 ${overview?.weeks.length ?? 16}주`);
  let past = $derived(overview?.weeks.filter((week) => week.phase === 'past').length ?? 0);
  let folded = $derived(!showPast && past > 0 && Boolean(overview?.weeks.some((week) => week.phase !== 'past')));
  let shownWeeks = $derived(overview ? folded ? overview.weeks.filter((week) => week.phase !== 'past') : overview.weeks : []);
  let currentWeek = $derived(overview?.weeks.find((week) => week.phase === 'current') ?? null);

  function monthDay(day: string, withYear = false): string {
    return `${withYear ? `${day.slice(0, 4)}년 ` : ''}${Number(day.slice(5, 7))}월 ${Number(day.slice(8, 10))}일`;
  }
  // "9월 15일–21일", "9월 29일–10월 5일"; the years show when they differ.
  function span(start: string, end: string): string {
    if (start.slice(0, 4) !== end.slice(0, 4)) return `${monthDay(start, true)}–${monthDay(end, true)}`;
    if (start.slice(0, 7) === end.slice(0, 7)) return `${monthDay(start)}–${Number(end.slice(8, 10))}일`;
    return `${monthDay(start)}–${monthDay(end)}`;
  }
  // A term's weeks are its school weeks (1주차 from the week of its first day); without a term they count from now.
  function weekName(week: PlannerOverviewWeek): string {
    if (overview?.term) return `${week.number}주차`;
    return week.number === 1 ? '이번 주' : week.number === 2 ? '다음 주' : `${week.number - 1}주 뒤`;
  }
  function work(week: PlannerOverviewWeek): number {
    return week.planned_min + week.remaining_min;
  }
  // The level in words: the colour only repeats them.
  function level(week: PlannerOverviewWeek): { word: string; tone: string } {
    if (week.phase === 'past') return { word: '지난 주', tone: 'past' };
    if (!work(week)) return { word: '할 일 없음', tone: 'none' };
    if (week.level === 'overloaded') return { word: '과부하 예상', tone: 'over' };
    if (week.level === 'tight') return { word: '빠듯함', tone: 'tight' };
    return { word: '여유', tone: 'clear' };
  }
  function percent(week: PlannerOverviewWeek): string {
    return week.phase !== 'past' && work(week) && week.load !== null ? `${Math.round(week.load * 100)}%` : '';
  }
  function hours(week: PlannerOverviewWeek): string {
    if (week.phase === 'past') return week.done_min ? `끝낸 블록 ${durationLabel(week.done_min)}` : '끝낸 블록 없음';
    const available = week.available_min ? durationLabel(week.available_min) : '없음';
    const time = `쓸 수 있는 시간 ${available}${week.phase === 'current' ? ' (지금부터)' : ''}`;
    // A week without work already says 할 일 없음 as its level.
    return work(week) ? `할 일 ${durationLabel(work(week))} · ${time}` : time;
  }
  // What the work is made of: blocks already placed, estimates still to place, and what was finished.
  function detail(week: PlannerOverviewWeek): string {
    if (week.phase === 'past') return '';
    return [
      week.planned_min ? `블록 ${durationLabel(week.planned_min)}` : '',
      week.remaining_min ? `남은 예상 ${durationLabel(week.remaining_min)}` : '',
      week.done_min ? `끝낸 블록 ${durationLabel(week.done_min)}` : '',
    ].filter(Boolean).join(' · ');
  }
  // Fixed events of the week, counted.
  function events(week: PlannerOverviewWeek): string {
    return [
      week.exam_count ? `시험 ${week.exam_count}개` : '',
      week.academic_event_count ? `학사 일정 ${week.academic_event_count}개` : '',
    ].filter(Boolean).join(' · ');
  }
  // Work whose size is unknown: counted, never turned into time (PHASE4-PLAN R7).
  function unknown(week: PlannerOverviewWeek): string {
    const parts = [
      week.assignment_count ? `과제 마감 ${week.assignment_count}개` : '',
      week.notice_deadline_count ? `공지 마감 ${week.notice_deadline_count}개` : '',
      week.unestimated_count ? `예상 없는 할 일 ${week.unestimated_count}개` : '',
    ].filter(Boolean);
    return parts.length ? `시간 모름 · ${parts.join(' · ')}` : '';
  }
  // Widths in % of the bar: blocks, then the estimates still to place, and where the available time ends.
  function meter(week: PlannerOverviewWeek): { planned: number; remaining: number; capacity: number | null } {
    const total = work(week);
    if (week.available_min > 0) {
      const planned = Math.min(week.planned_min / week.available_min, SCALE) / SCALE;
      const all = Math.min(total / week.available_min, SCALE) / SCALE;
      return { planned: planned * 100, remaining: (all - planned) * 100, capacity: 100 / SCALE };
    }
    if (total > 0) return { planned: week.planned_min / total * 100, remaining: week.remaining_min / total * 100, capacity: null };
    return { planned: 0, remaining: 0, capacity: null };
  }
  function preparable(week: PlannerOverviewWeek): PlannerCommitment[] {
    if (!onexamprep || !settings.exam_prep || !overview?.term || week.phase === 'past') return [];
    const zone = overview.time_zone;
    return exams.filter((exam) => {
      const day = zonedParts(Date.parse(exam.start_at), zone).date;
      return week.start <= day && day <= week.end && Date.parse(exam.start_at) > now;
    });
  }
  function counted(view: PlannerTermOverview): string {
    const items = ['시험', ...(view.assignments_counted ? ['사이버캠퍼스 과제 마감'] : []), view.all_notice_deadlines ? '모든 공지의 마감' : '저장한 공지의 마감',
      ...(view.academic_events_counted ? ['학사 일정'] : []), '예상 시간이 없는 할 일'];
    return `개수는 캘린더에 보이는 날짜의 주에 셉니다: ${items.join(', ')}.`;
  }
</script>

<section class="term-overview" aria-labelledby="term-overview-heading" aria-busy={loading} in:fade>
  <div class="term-toolbar">
    <h2 id="term-overview-heading">{title}</h2>
    <div class="term-nav">
      {#if terms.length}
        <label class="sr-only" for="term-overview-term">학기</label><select class="term-pick" id="term-overview-term" value={chosen ?? overview?.term?.id ?? ''} disabled={!overview} onchange={(event) => { chosen = event.currentTarget.value || null; }}>
          {#if !todayTerm}<option value="">앞으로 16주</option>{/if}
          {#each terms as term (term.id)}<option value={term.id}>{term.title}</option>{/each}
        </select>
      {/if}
      {@render switcher()}
    </div>
  </div>
  <div class="term-options">
    {#if checks?.on_server}
    <label class="term-toggle"><input type="checkbox" checked={checks.overload_check} disabled={saving || !desktop} aria-describedby="term-overload-server" onchange={(event) => void setAlerts(event.currentTarget)} />과부하 주 알림</label>
    <span class="footnote" id="term-overload-server">{overloadOnServerText(checks)} 알림을 누르면 이 보기에서 그 주가 열립니다.</span>
    {:else}
    <label class="term-toggle"><input type="checkbox" checked={settings.overload_alerts} disabled={saving || !desktop} onchange={(event) => void setAlerts(event.currentTarget)} />과부하 주 알림</label>
    <span class="footnote">켜면 앞으로 4주 가운데 할 일이 쓸 수 있는 시간을 넘는 가장 이른 주를 하루에 한 번 알립니다. 알림·백그라운드에서 알림을 켜 두어야 보내고, 알림을 누르면 이 보기에서 그 주가 열립니다.</span>
    {/if}
  </div>
  {#if switchError}<p class="archive-error" role="alert">{switchError}</p>{/if}
  {#if error}<p class="archive-error" role="alert">학기 보기를 불러오지 못했습니다. {error}<button class="text-button" disabled={loading} onclick={() => void load(chosen)}>다시 시도</button></p>{/if}
  {#if overview}
    <p class="term-summary">
      {#if overview.term}{span(overview.term.start_date, overview.term.end_date)} · {overview.weeks.length}주{#if currentWeek}{' · '}지금 {currentWeek.number}주차{/if}
      {:else}학기가 없어 이번 주부터 16주를 보여 줍니다.{#if onsemester}{' '}<button class="text-button" onclick={onsemester}>설정 › 학기에서 학기 넣기</button>{/if}{/if}
    </p>
    <div class="term-legend">
      <span class="term-legend-items" aria-hidden="true"><span class="term-key planned"></span>확정한 블록<span class="term-key remaining"></span>남은 예상<span class="term-key capacity"></span>쓸 수 있는 시간</span>
      <Hint label="부하">부하는 그 주의 확정한 블록과 아직 블록이 없는 할 일의 남은 예상 시간을 쓸 수 있는 시간으로 나눈 값입니다. 쓸 수 있는 시간은 가용 시간에서 약속·수업·시험과 끝낸 블록을 빼고 하루 집중 한도까지 센 시간이고, 이번 주는 지금부터 셉니다. 85%부터 빠듯함, 100%를 넘으면 과부하 예상입니다. 예상 시간은 설정 › 계획의 추정 기준({overview.risk_level === 'p90' ? '넉넉하게' : '보통'})으로 셉니다. 마감이 지난 할 일은 이번 주에 넣습니다.</Hint>
    </div>
    {#if past && overview.weeks.some((week) => week.phase !== 'past')}
      <button class="text-button term-past-toggle" aria-expanded={!folded} aria-controls="term-weeks" onclick={() => showPast = !showPast}>{folded ? `지난 주 ${past}개 보기` : '지난 주 접기'}</button>
    {/if}
    <ol class="term-weeks" id="term-weeks" aria-label="주별 부하">
      {#each shownWeeks as week (week.start)}
        {@const words = level(week)}
        {@const bar = meter(week)}
        {@const more = detail(week)}
        {@const fixed = events(week)}
        {@const vague = unknown(week)}
        {@const prep = preparable(week)}
        <li class="term-week" class:past={week.phase === 'past'} class:selected={week.start <= selected && selected <= week.end}>
          <button class="term-week-open" id={`term-week-${week.start}`} onclick={() => onmonth(week.phase === 'current' ? today : week.start)}>
            <span class="term-week-name">
              <span class="term-week-number">{weekName(week)}</span>
              <span class="term-week-days">{span(week.start, week.end)}</span>
              {#if overview.term && week.phase === 'current'}<span class="term-week-now">이번 주</span>{/if}
            </span>
            {#if week.phase === 'past'}<span class="term-meter empty" aria-hidden="true"></span>
            {:else}<span class="term-meter" aria-hidden="true">
              <span class="term-meter-track"><span class="term-meter-planned" style:width={`${bar.planned}%`}></span><span class="term-meter-remaining" style:width={`${bar.remaining}%`}></span></span>
              {#if bar.capacity !== null}<span class="term-meter-capacity" style:left={`${bar.capacity}%`}></span>{/if}
            </span>{/if}
            <span class="term-week-summary">
              <span class="term-week-load"><span class={`term-level ${words.tone}`}>{words.word}</span>{#if percent(week)}{' '}<span class="term-percent">{percent(week)}</span>{/if}{' · '}{hours(week)}</span>
              {#if more}<span class="term-week-detail">{more}</span>{/if}
              {#if fixed}<span class="term-week-detail">{fixed}</span>{/if}
              {#if vague}<span class="term-week-detail term-week-unknown">{vague}</span>{/if}
            </span>
            <span class="sr-only">달 보기에서 이 주 보기</span>
          </button>
          {#if prep.length}
            <ul class="term-week-exams" aria-label={`${weekName(week)} 시험 준비`}>
              {#each prep as exam (exam.id)}<li><button class="text-button" onclick={() => overview?.term && onexamprep?.({ term: { id: overview.term.id, title: overview.term.title }, exam_id: exam.id })}>{exam.title} 시험 준비</button></li>{/each}
            </ul>
          {/if}
        </li>
      {/each}
    </ol>
    <p class="footnote term-footnote">{counted(overview)}{#if overview.undated_count}{' '}마감 없는 할 일 {overview.undated_count}개(남은 예상 {durationLabel(overview.undated_min)})는 어느 주에도 넣지 않았습니다.{/if}</p>
  {:else if loading}
    <p class="loading" role="status">학기 보기를 불러오는 중…</p>
  {/if}
</section>

<style>
  .term-overview { grid-column: 1 / -1; min-width: 0; display: grid; gap: 10px; }
  .term-toolbar { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; }
  .term-toolbar h2 { font-size: 17px; font-weight: 650; }
  .term-nav { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; }
  .term-pick { font: inherit; font-size: 12.5px; color: var(--text); background: var(--field); border: 1px solid var(--line-strong); border-radius: 6px; padding: 3px 8px; max-width: 16em; }
  .term-options { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 12px; }
  .term-toggle { display: inline-flex; align-items: center; gap: 6px; font-size: 12.5px; }
  .term-summary { margin: 0; font-size: 12.5px; color: var(--secondary); font-variant-numeric: tabular-nums; }
  .term-legend { display: flex; align-items: center; gap: 6px; font-size: 11.5px; color: var(--secondary); }
  .term-legend-items { display: inline-flex; flex-wrap: wrap; align-items: center; gap: 4px; }
  .term-key { display: inline-block; width: 14px; height: 8px; border-radius: 2px; margin-left: 6px; }
  .term-key:first-child { margin-left: 0; }
  .term-key.planned { background: var(--accent); }
  .term-key.remaining { background: repeating-linear-gradient(135deg, var(--accent) 0 2px, transparent 2px 5px); box-shadow: inset 0 0 0 1px var(--accent); }
  .term-key.capacity { width: 2px; height: 12px; border-radius: 0; background: var(--text); }
  .term-weeks { list-style: none; margin: 0; padding: 0; border-top: 1px solid var(--line); }
  .term-week { border-bottom: 1px solid var(--line); }
  .term-week.selected { background: var(--soft); }
  .term-week-open { display: grid; grid-template-columns: 8em minmax(96px, 1fr) minmax(0, 1.7fr); align-items: center; gap: 4px 16px; width: 100%; padding: 8px; border: 0; border-radius: 0; background: transparent; color: var(--text); font: inherit; text-align: left; }
  .term-week-open:hover { background: var(--hover); }
  .term-week-name { display: flex; flex-direction: column; gap: 1px; min-width: 0; }
  .term-week-number { font-size: 13px; font-weight: 650; }
  .term-week-days, .term-week-detail { font-size: 11.5px; color: var(--secondary); font-variant-numeric: tabular-nums; }
  .term-week-now { font-size: 11px; font-weight: 600; color: var(--accent); }
  .term-meter { position: relative; display: flex; align-items: center; height: 14px; min-width: 0; }
  .term-meter-track { display: flex; width: 100%; height: 8px; overflow: hidden; border-radius: 4px; background: var(--line); }
  .term-meter-planned { background: var(--accent); }
  .term-meter-remaining { background: repeating-linear-gradient(135deg, var(--accent) 0 2px, transparent 2px 5px); }
  .term-meter-capacity { position: absolute; top: 0; bottom: 0; width: 2px; margin-left: -1px; background: var(--text); }
  .term-week-summary { display: flex; flex-direction: column; gap: 2px; min-width: 0; }
  .term-week-load { font-size: 12.5px; font-variant-numeric: tabular-nums; overflow-wrap: anywhere; }
  .term-level { font-weight: 650; }
  .term-level.over { color: var(--danger); }
  .term-level.tight { color: var(--text); }
  .term-level.clear, .term-level.none, .term-level.past { font-weight: 550; color: var(--secondary); }
  .term-percent { font-weight: 600; }
  .term-week.past .term-week-number, .term-week.past .term-week-load { color: var(--muted); }
  .term-week-exams { list-style: none; margin: 0; padding: 0 8px 8px calc(8em + 24px); display: flex; flex-wrap: wrap; gap: 2px 12px; }
  .term-footnote { margin: 0; }
  .term-past-toggle { justify-self: start; }
  @media (max-width: 800px) {
    .term-week-open { grid-template-columns: minmax(0, 1fr); gap: 6px; }
    .term-week-name { flex-direction: row; flex-wrap: wrap; align-items: baseline; gap: 2px 8px; }
    .term-week-exams { padding-left: 8px; }
    .term-meter.empty { display: none; }
  }
  /* The phone (PHASE6-PLAN §2.1): the narrow rule above at any width, a week's name, bar and words
     stacked; text two steps up and the controls a thumb's size. */
  :global(:root[data-form=phone]) .term-toolbar h2 { font-size: 19px; }
  :global(:root[data-form=phone]) .term-nav { flex: 1 1 100%; flex-wrap: nowrap; gap: 8px; }
  :global(:root[data-form=phone]) .term-pick { flex: 1 1 0; min-width: 0; min-height: 44px; max-width: none; font-size: 15px; }
  :global(:root[data-form=phone]) .term-toggle { min-height: 44px; gap: 10px; font-size: 15px; }
  :global(:root[data-form=phone]) .term-toggle input { width: 20px; height: 20px; margin: 0; }
  :global(:root[data-form=phone]) .term-options .footnote { margin: 0; font-size: 13px; }
  :global(:root[data-form=phone]) .term-summary { font-size: 14px; }
  :global(:root[data-form=phone]) .term-summary .text-button { min-height: 44px; }
  :global(:root[data-form=phone]) .archive-error .text-button { min-height: 44px; }
  :global(:root[data-form=phone]) .term-legend { font-size: 13px; }
  :global(:root[data-form=phone]) .term-past-toggle { min-height: 44px; }
  :global(:root[data-form=phone]) .term-week-open { grid-template-columns: minmax(0, 1fr); gap: 6px; min-height: 52px; padding: 10px 8px; }
  :global(:root[data-form=phone]) .term-week-open:hover { background: transparent; }
  :global(:root[data-form=phone]) .term-week-name { flex-direction: row; flex-wrap: wrap; align-items: baseline; gap: 2px 8px; }
  :global(:root[data-form=phone]) .term-week-number { font-size: 16px; }
  :global(:root[data-form=phone]) .term-week-days { font-size: 13px; }
  :global(:root[data-form=phone]) .term-week-detail { font-size: 13px; }
  :global(:root[data-form=phone]) .term-week-now { font-size: 13px; }
  :global(:root[data-form=phone]) .term-week-load { font-size: 15px; }
  :global(:root[data-form=phone]) .term-meter.empty { display: none; }
  :global(:root[data-form=phone]) .term-week-exams { padding: 0 8px 8px; }
  :global(:root[data-form=phone]) .term-week-exams .text-button { min-height: 44px; }
  :global(:root[data-form=phone]) .term-footnote { font-size: 13px; }
</style>
