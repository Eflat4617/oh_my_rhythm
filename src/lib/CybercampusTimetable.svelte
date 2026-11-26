<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { CybercampusTimetable } from './types';
  import { archiveError, wallTime } from './archive-format';
  import { clock } from './clock.svelte';
  import { eclassTerm, previewTimetable, type TimetableAddition, type TimetableLine } from './cybercampus-timetable';
  import { slide } from './motion';

  // 사이버캠퍼스에서 시간 읽기 (DECISIONS U35): reads the current courses' lecture times when opened, shows what would go into
  // the timetable and what would not, and hands the rows to the table only on 표에 넣기; the table's own 시간표 저장 saves them.
  // `lines` are the table's rows as they stand, `room` how many more it takes. eClass's times are Korean wall-clock times,
  // so with the hours in another zone nothing is offered.
  let { lines, room, zone, locked = false, onadd, onclose, onsettings }: {
    lines: TimetableLine[]; room: number; zone: string; locked?: boolean;
    onadd: (rows: TimetableAddition[]) => void; onclose: () => void; onsettings: () => void;
  } = $props();
  let loading = $state(true);
  let error = $state('');
  let result = $state<CybercampusTimetable | null>(null);
  let disposed = false;
  let korean = $derived(zone === 'Asia/Seoul');
  let preview = $derived(result ? previewTimetable(result, lines, room) : null);
  let loginProblem = $derived(/로그인/.test(error));

  const dayNames = ['', '월', '화', '수', '목', '금', '토', '일'];
  function meets(row: { weekdays: number[]; start: string; end: string }) {
    return row.weekdays.map((day) => dayNames[day]).join('·') + ' ' + wallTime(row.start, clock.format) + '–' + wallTime(row.end, clock.format);
  }

  async function read() {
    loading = true;
    error = '';
    result = null;
    try {
      const value = await invoke<CybercampusTimetable>('cybercampus_read_timetable');
      if (!disposed) result = value;
    } catch (reason) {
      if (!disposed) error = archiveError(reason);
    } finally {
      if (!disposed) loading = false;
    }
  }
  function cancel() {
    void invoke('cybercampus_cancel_read').catch(() => { /* The read ends on its own. */ });
  }
  onMount(() => { void read(); });
  onDestroy(() => {
    disposed = true;
    if (loading) cancel();
  });
</script>

<section class="eclass-timetable" id="timetable-eclass-panel" aria-labelledby="timetable-eclass-heading" transition:slide>
  <div class="eclass-head">
    <h4 id="timetable-eclass-heading">사이버캠퍼스 수업 시간</h4>
    <button type="button" class="text-button" onclick={onclose}>{loading ? '취소' : '닫기'}</button>
  </div>
  {#if loading}
    <p class="loading" role="status">사이버캠퍼스에서 강좌마다 수업 시간을 읽고 있습니다. 강좌 하나에 1–2초쯤 걸립니다…</p>
  {:else if error}
    <p class="archive-error" role="alert">{error}</p>
    <div class="eclass-actions">
      {#if loginProblem}<button type="button" class="button secondary small" onclick={onsettings}>사이버캠퍼스 로그인 설정</button>{/if}
      <button type="button" class="button secondary small" onclick={() => void read()}>다시 읽기</button>
    </div>
  {:else if result && preview}
    <p class="footnote">사이버캠퍼스 {eclassTerm(result.year, result.term)} 강좌 {result.courses.length}개를 읽었습니다. 표에 넣은 뒤 시간표 저장을 눌러야 저장됩니다. 이미 있는 줄은 바꾸지 않습니다.</p>
    {#if !korean}
      <p class="ai-caution" role="note">가용 시간의 시간대가 {zone}이어서 넣지 않습니다. 사이버캠퍼스의 수업 시간은 한국 시간이라, 시간대를 Asia/Seoul로 바꾸거나 직접 넣어 주세요.</p>
    {:else if preview.add.length}
      <h5 class="eclass-subhead">넣을 수업 {preview.add.length}개</h5>
      <ul class="eclass-list" aria-label="넣을 수업">
        {#each preview.add as row (row.course_key + row.start + row.weekdays.join())}
          <li><span class="eclass-name">{row.title}</span><span class="notice-meta"><span>{meets(row)}</span>{#if row.location}<span>{row.location}</span>{/if}{#if row.from_card}<span>강좌 카드의 시간</span>{/if}</span></li>
        {/each}
      </ul>
    {:else}
      <p class="muted">새로 넣을 수업이 없습니다.</p>
    {/if}
    {#if preview.skip.length}
      <h5 class="eclass-subhead">넣지 않는 강좌 {preview.skip.length}개</h5>
      <ul class="eclass-list" aria-label="넣지 않는 강좌">
        {#each preview.skip as row, index (index)}
          <li><span class="eclass-name">{row.title}</span><span class="notice-meta"><span>{row.reason}</span></span></li>
        {/each}
      </ul>
    {/if}
    <div class="eclass-actions">
      {#if korean && preview.add.length}<button type="button" class="button small" id="timetable-eclass-add" disabled={locked} onclick={() => { if (preview) onadd(preview.add); }}>{preview.add.length}개 수업을 표에 넣기</button>{/if}
      <button type="button" class="button secondary small" disabled={locked} onclick={() => void read()}>다시 읽기</button>
    </div>
  {/if}
</section>

<style>
  .eclass-timetable { display: grid; gap: 8px; margin: 8px 0 12px; padding: 12px 14px; border: 1px solid var(--line); border-radius: 10px; background: var(--surface); }
  .eclass-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
  .eclass-head h4 { margin: 0; font-size: 14px; font-weight: 650; color: var(--text); }
  .eclass-subhead { margin: 4px 0 0; font-size: 12px; font-weight: 650; color: var(--secondary); }
  .eclass-list { display: grid; gap: 6px; margin: 0; padding: 0; list-style: none; }
  .eclass-list li { display: grid; gap: 2px; }
  .eclass-name { font-size: 13px; font-weight: 600; color: var(--text); overflow-wrap: anywhere; }
  .eclass-actions { display: flex; flex-wrap: wrap; gap: 8px; }
  /* The phone (PHASE6-PLAN §2.1–2.2): text two steps up, buttons a thumb's size. */
  :global(:root[data-form=phone]) .eclass-head h4 { font-size: 16px; }
  :global(:root[data-form=phone]) .eclass-name { font-size: 15px; }
  :global(:root[data-form=phone]) .eclass-subhead { font-size: 14px; }
  :global(:root[data-form=phone]) .eclass-timetable :is(.footnote, .muted, .loading, .archive-error, .ai-caution, .notice-meta) { font-size: 14px; line-height: 1.6; }
  :global(:root[data-form=phone]) .eclass-timetable :is(.button, .text-button) { min-height: 44px; font-size: 15px; }
</style>
