<script lang="ts">
  import { onMount, tick } from 'svelte';
  import type { PlannerCommitment } from './types';
  import { clock } from './clock.svelte';
  import { addDays, blockTime, dayLabel, listCommitments, repeatLabel, zonedInstant, zonedParts, type CommitmentOutcome } from './planner';
  import CommitmentDialog from './CommitmentDialog.svelte';
  import Hint from './Hint.svelte';

  // 설정 › 계획 › 약속 (PHASE3-PLAN §2.9): the appointments of the next 14 days
  // in the planner's zone, by day, so they can be added, changed and deleted
  // while the calendar is off. Each one opens the 약속 dialog. An appointment
  // write moves the hours' version, so `onchange` lets the pane read it again.
  let { zone, semester = false, onchange }: {
    // The planner's zone, whose days the list follows.
    zone: string;
    // The 학기 extension is on: the dialog offers kinds, terms and places.
    semester?: boolean;
    onchange: () => void;
  } = $props();

  const DAYS = 14;
  interface Occurrence { key: string; start: string; end: string; commitment: PlannerCommitment }

  let rows = $state<{ date: string; items: Occurrence[] }[]>([]);
  let loading = $state(true);
  let loadFailed = $state(false);
  let error = $state('');
  let feedback = $state('');
  let today = $state('');
  let dialog = $state<{ commitment: PlannerCommitment | null; date: string } | null>(null);
  let request = 0;
  let active = true;

  onMount(() => {
    void load();
    return () => { active = false; };
  });

  // Each occurrence under the day it starts, or today for one that began before it.
  async function load() {
    const current = ++request;
    today = zonedParts(Date.now(), zone).date;
    try {
      const listed = await listCommitments(zonedInstant(today, '00:00', zone), zonedInstant(addDays(today, DAYS), '00:00', zone));
      if (!active || current !== request) return;
      const days = new Map<string, Occurrence[]>();
      for (const { occurrences, ...commitment } of listed) {
        for (const occurrence of occurrences) {
          const date = zonedParts(Date.parse(occurrence.start_at), zone).date;
          const day = date < today ? today : date;
          days.set(day, [...days.get(day) ?? [], { key: `${commitment.id}-${Date.parse(occurrence.start_at)}`, start: occurrence.start_at, end: occurrence.end_at, commitment }]);
        }
      }
      rows = [...days].sort(([a], [b]) => a.localeCompare(b))
        .map(([date, items]) => ({ date, items: items.sort((a, b) => Date.parse(a.start) - Date.parse(b.start) || a.key.localeCompare(b.key)) }));
      loadFailed = false;
    } catch {
      if (active && current === request) loadFailed = true;
    } finally {
      if (active && current === request) loading = false;
    }
  }

  function title(commitment: PlannerCommitment): string {
    return commitment.title.trim() || '제목 없는 약속';
  }

  // "오후 2:00–3:30" on its day; one that began on an earlier day says from when.
  function timeOf(item: Occurrence, date: string): string {
    const time = blockTime(item.start, item.end, zone, clock.format);
    return time.date === date ? time.time : `${dayLabel(time.date)}부터`;
  }

  function nameOf(item: Occurrence, label: string, date: string): string {
    const { commitment } = item;
    const repeat = repeatLabel(commitment.rrule, zonedParts(Date.parse(commitment.start_at), commitment.time_zone).date);
    const kind = commitment.kind === 'class' ? '수업' : commitment.kind === 'exam' ? '시험' : '';
    return [`${label} ${timeOf(item, date)} ${title(commitment)}`, kind, repeat, commitment.source === 'google' ? '읽기 전용' : ''].filter(Boolean).join(', ');
  }

  function open(commitment: PlannerCommitment | null) {
    feedback = '';
    error = '';
    dialog = { commitment, date: today };
  }

  async function closed(outcome: CommitmentOutcome | null) {
    dialog = null;
    if (!outcome) return;
    feedback = outcome.feedback ?? '';
    error = outcome.error ?? '';
    onchange();
    await load();
    // An appointment that moved out of view or was deleted took its button with it.
    await tick();
    if (!document.activeElement || document.activeElement === document.body) document.getElementById('planner-commitment-add')?.focus();
  }
</script>

<section id="planner-commitments" aria-labelledby="commitments-title">
  <div class="settings-group-title"><h3 id="commitments-title">약속</h3><Hint label="약속">수업, 모임, 아르바이트처럼 이미 정해진 시간입니다. 계획은 가용 시간 안이라도 약속과 겹치게 블록을 잡지 않습니다. 매주 반복되는 약속은 요일을 골라 한 번에 정할 수 있습니다. 약속을 바꿔도 이미 확정한 블록은 그대로 두고, 다음에 만드는 일정안부터 반영합니다.</Hint></div>
  {#if error}<p class="archive-error" role="alert">{error}</p>{/if}
  <p class="archive-feedback" role="status" aria-live="polite">{feedback}</p>
  {#if loading}
    <p class="loading" role="status">약속을 불러오는 중입니다…</p>
  {:else if loadFailed}
    <p class="archive-error" role="alert">약속을 불러오지 못했습니다.<button class="text-button" onclick={() => void load()}>다시 시도</button></p>
  {:else if !rows.length}
    <p class="muted commitments-empty">앞으로 {DAYS}일 동안 정한 약속이 없습니다.</p>
  {/if}
  <div class="settings-group" role="group" aria-labelledby="commitments-title">
    {#each rows as row (row.date)}
      {@const label = row.date === today ? `오늘 · ${dayLabel(row.date)}` : dayLabel(row.date)}
      <div class="settings-row chip-row commitment-row">
        <span class="row-label" id={`commitment-day-${row.date}`}>{label}</span>
        <ul class="chip-list" aria-labelledby={`commitment-day-${row.date}`}>
          {#each row.items as item (item.key)}
            <li><button class="commitment-chip" class:read-only={item.commitment.source === 'google'} aria-label={nameOf(item, dayLabel(row.date), row.date)} title={title(item.commitment)} onclick={() => open(item.commitment)}>
              <span class="commitment-time">{timeOf(item, row.date)}</span> <span class="commitment-name">{title(item.commitment)}</span>
            </button></li>
          {/each}
        </ul>
      </div>
    {/each}
    <div class="settings-row commitment-add">
      <button class="window-add" id="planner-commitment-add" aria-label="약속 추가" onclick={() => open(null)}>+ 약속 추가</button>
      <span class="footnote">앞으로 {DAYS}일 동안의 약속입니다.</span>
    </div>
  </div>
  {#if dialog}<CommitmentDialog commitment={dialog.commitment} date={dialog.date} {zone} {semester} onclose={(outcome) => void closed(outcome)} />{/if}
</section>

<style>
  #planner-commitments { margin-top: 26px; }
  #planner-commitments .archive-feedback:empty { display: none; }
  .commitments-empty { margin: 0 0 8px 4px; }
  /* A date ("12월 24일 (목)", "오늘 · …") is wider than a weekday. */
  .commitment-row > .row-label { flex-basis: 136px; }
  @media (max-width: 640px) {
    .commitment-row > .row-label { flex-basis: 100%; }
  }
  .commitment-chip, .window-add {
    min-height: 26px;
    max-width: 100%;
    padding: 2px 11px;
    border: 1px solid var(--line-strong);
    border-radius: 13px;
    background: var(--surface);
    font-size: 12px;
    color: var(--text);
  }
  .commitment-chip { display: inline-flex; gap: 4px; align-items: baseline; text-align: left; }
  .commitment-time { flex: none; font-variant-numeric: tabular-nums; color: var(--secondary); }
  .commitment-name { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .commitment-chip.read-only { border-style: dotted; }
  .commitment-chip:hover:not(:disabled), .window-add:hover:not(:disabled) { border-color: var(--accent); color: var(--accent); }
  .window-add { border-style: dashed; background: transparent; color: var(--secondary); white-space: nowrap; }
  .commitment-add { flex-wrap: wrap; gap: 6px 12px; min-height: 0; }
  /* The phone (PHASE6-PLAN §2.1–2.2): the chips a thumb's size, text two steps up. */
  :global(:root[data-form=phone]) .commitment-chip, :global(:root[data-form=phone]) .window-add { min-height: 44px; padding: 4px 16px; border-radius: 22px; align-items: center; font-size: 15px; }
</style>
