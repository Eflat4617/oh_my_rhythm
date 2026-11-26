<script lang="ts">
  import { onMount } from 'svelte';
  import type { CampusEvent } from './types';
  import { localDayKey } from './archive-format';
  import { campusEvents, dayLabel, shiftDay, weekdayOf } from './campus';

  // The academic calendar's 개강 and 종강 rows offered beside 설정 › 학기's term
  // form while 생활 정보 is on (PHASE4-PLAN §2.2, §2.7): only rows named exactly
  // so, and nothing is filled until the person picks one.
  let { start, end, disabled = false, onpick }: {
    // The form's 개강일 and 종강일, so the one already chosen reads as pressed.
    start: string;
    end: string;
    disabled?: boolean;
    onpick: (field: 'start_date' | 'end_date', day: string) => void;
  } = $props();

  const today = localDayKey(new Date());
  let rows = $state<CampusEvent[]>([]);
  onMount(() => {
    let active = true;
    // 200 days either way holds the term under way and the next one (a read covers at most 400).
    campusEvents(shiftDay(today, -200), shiftDay(today, 200))
      .then((events) => { if (active) rows = events; })
      // A suggestion only: without it the dates are typed in.
      .catch(() => {});
    return () => { active = false; };
  });
  let starts = $derived(rows.filter((row) => row.title === '개강'));
  let ends = $derived(rows.filter((row) => row.title === '종강'));
  function label(day: string): string {
    return `${dayLabel(day, today)} (${weekdayOf(day)})`;
  }
</script>

{#snippet days(field: 'start_date' | 'end_date', found: CampusEvent[], chosen: string, name: string)}
  {#each found as row (row.id)}{' '}<button type="button" class="text-button" aria-pressed={chosen === row.start_day} aria-label={`${dayLabel(row.start_day, today)} ${weekdayOf(row.start_day)}요일을 ${name}로 쓰기`} {disabled} onclick={() => onpick(field, row.start_day)}>{label(row.start_day)}</button>{/each}
{/snippet}

{#if starts.length || ends.length}
  <p class="footnote campus-dates">
    {#if starts.length}<span>학사 일정의 개강:{@render days('start_date', starts, start, '개강일')}</span>{/if}
    {#if ends.length}<span>학사 일정의 종강:{@render days('end_date', ends, end, '종강일')}</span>{:else}<span>종강은 학사 일정에 없어 직접 넣어 주세요.</span>{/if}
  </p>
{/if}

<style>
  .campus-dates { display: flex; flex-wrap: wrap; align-items: baseline; gap: 2px 12px; margin: 6px 0 0 4px; word-break: keep-all; }
  .campus-dates .text-button { margin-left: 4px; font-variant-numeric: tabular-nums; }
  .campus-dates .text-button[aria-pressed='true'] { font-weight: 650; text-decoration: underline; text-underline-offset: 3px; }
</style>
