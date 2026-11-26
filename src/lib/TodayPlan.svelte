<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { PlannerBlock, PlannerToday, PlannerTodayBlock, PlannerTodayProposal, PlannerWorkSession } from './types';
  import { clock } from './clock.svelte';
  import { blockTime, dayCounts, durationLabel, isStale, plannerError, plannerErrorCode, riskText, slackNote, type PlanRequest } from './planner';
  import FocusSeats from './FocusSeats.svelte';
  import Icon from './Icon.svelte';
  import Popover from './Popover.svelte';
  import { SeatWatch } from './seat-watch.svelte';
  import TodayProposal from './TodayProposal.svelte';
  import TodayReplan from './TodayReplan.svelte';
  import { slide } from './motion';

  // 오늘의 블록 (PHASE2-PLAN §2.5, DECISIONS U15): the top of Today's week pane
  // while 계획 is on. It shows the day of every plan in force (DECISIONS D33):
  // the first three blocks still to do whatever their plan, how many more are
  // left and how many the day finished (DECISIONS D36), the slack of the dues
  // ahead and why the day is at risk, in words. A row opens a popover that starts focusing
  // on its block (or opens 집중 on the block being focused), locks the block in
  // place, or shortens or moves it through a proposal approved in a dialog
  // (TodayProposal), made against the version of the block's plan. A clicked
  // block reminder points at its row. Pending 다시 맞추기 proposals show above the
  // rows and the heading asks for one (TodayReplan). While the 열람실 choice
  // 집중과 함께 쓰기 is on, a block's popover also holds 좌석 확인 and the
  // display room's line (FocusSeats, DECISIONS D41). After device sync merged another device's
  // records (task Z4), plans whose blocks ahead gave way offer 다시 맞추기 (TodayReplan) and
  // overlapping terms point to 설정 › 학기. The day is read again when the pane shows,
  // each minute, when the window comes back and whenever App's planner revision
  // moves.
  let { desktop, revision, seats = false, onplan, onfocus, focusSession = null, onopenfocus, point = null, onpointed, replanPoint = null, onreplanpointed, syncReplan = [], onsyncreplan, syncTerms = false, onsemester, onsyncterms }: {
    desktop: boolean;
    // App's plannerRevision: a planner write elsewhere reads the day again.
    revision: number;
    // The studium extension is on: the seat row shows while its choice 집중과 함께 쓰기 is.
    seats?: boolean;
    // Set while 계획 세우기 can open: the empty state offers it.
    onplan?: (request: PlanRequest) => void;
    // A focus session started from a block.
    onfocus?: (session: PlannerWorkSession) => void;
    // The session being focused or paused (App's focus row): its block says so.
    focusSession?: PlannerWorkSession | null;
    // Opens 집중 on that session.
    onopenfocus?: () => void;
    // A clicked block reminder: its block's row is focused and marked once the day is read.
    point?: { id: string; token: number } | null;
    // The reminder was pointed at (or its block is not on the pane).
    onpointed?: () => void;
    // A clicked 다시 맞추기 alert: its proposal opens once, then the request is cleared.
    replanPoint?: { id: string; token: number } | null;
    onreplanpointed?: () => void;
    // Device sync's merge: the plans whose blocks ahead gave way to another device's, and what
    // clears one (null: all).
    syncReplan?: string[];
    onsyncreplan?: (id: string | null) => void;
    // Device sync's merge left terms whose dates overlap: 설정 › 학기 says which; or the line is closed.
    syncTerms?: boolean;
    onsemester?: () => void;
    onsyncterms?: () => void;
  } = $props();

  const MINUTE = 60_000;
  const STALE = '그사이 다른 곳에서 블록이 바뀌어 다시 불러왔습니다. 확인한 뒤 다시 시도해 주세요.';
  const UNSEEN = '알림을 보낸 블록은 여기 보이지 않습니다. 그사이 바뀌었거나 끝났거나, 남은 블록 세 개 뒤에 있을 수 있습니다.';

  let today = $state<PlannerToday | null>(null);
  let loadFailed = $state(false);
  let loading = $state(false);
  let busy = $state(false);
  let error = $state('');
  let feedback = $state('');
  let now = $state(Date.now());
  let active = true;
  let request = 0;
  let heading: HTMLElement;
  let replan: TodayReplan;
  // The open 줄이기 or 옮기기 dialog and the block it was opened on.
  let proposing = $state<{ kind: 'shrink' | 'reschedule'; block: PlannerTodayBlock } | null>(null);
  // The row a block reminder pointed at, marked until focus leaves it.
  let pointed = $state<string | null>(null);
  let pointing = 0;

  // The seats beside the popovers, watched while studium is on.
  const watch = new SeatWatch();
  $effect(() => {
    if (desktop && seats) return untrack(() => watch.open());
  });

  let note = $derived(today ? slackNote(today) : null);
  let counts = $derived(today ? dayCounts(today) : '');
  let reasons = $derived(today && today.risk.level !== 'low' ? today.risk.reasons : []);

  // A block reminder's click: once the day is read, its row takes focus.
  $effect(() => {
    const request = point;
    if (!request || !desktop || request.token === pointing) return;
    pointing = request.token;
    untrack(() => void pointAt(request.id));
  });

  // The first read, and another after each planner write elsewhere.
  $effect(() => {
    void revision;
    if (desktop) untrack(() => void load());
  });

  onMount(() => {
    const refresh = () => { if (document.visibilityState !== 'hidden') void load(); };
    const timer = window.setInterval(refresh, MINUTE);
    window.addEventListener('focus', refresh);
    document.addEventListener('visibilitychange', refresh);
    return () => {
      active = false;
      window.clearInterval(timer);
      window.removeEventListener('focus', refresh);
      document.removeEventListener('visibilitychange', refresh);
    };
  });

  // The newest read. A read that a later one superseded ends without the day, so pointing waits for this one.
  let reading: Promise<void> = Promise.resolve();
  function load(): Promise<void> {
    reading = read();
    return reading;
  }

  // Without a date the backend reads today in the plans' zone and names the day it read.
  async function read() {
    if (!desktop) return;
    const current = ++request;
    loading = !today;
    try {
      const day = await invoke<PlannerToday>('planner_today');
      if (!active || current !== request) return;
      today = day;
      loadFailed = false;
    } catch {
      if (active && current === request) loadFailed = true;
    } finally {
      if (active && current === request) {
        loading = false;
        now = Date.now();
      }
    }
  }

  async function pointAt(id: string) {
    await load();
    // A click that opens 오늘 from another page starts its read beside the pane's first one, which supersedes it.
    for (let newest = reading; ; newest = reading) {
      await newest;
      if (newest === reading) break;
    }
    if (!active) return;
    onpointed?.();
    if (!today?.blocks.some((block) => block.id === id)) {
      if (today) feedback = UNSEEN;
      return;
    }
    pointed = id;
    await tick();
    const row = document.getElementById(`today-block-row-${id}`);
    row?.scrollIntoView({ block: 'nearest' });
    row?.focus();
  }

  async function retry() {
    error = '';
    await load();
  }

  function title(block: PlannerTodayBlock): string {
    return block.title ?? '삭제된 할 일';
  }

  // The block being focused, by the session's state.
  const focusing = (block: PlannerTodayBlock) => block.status === 'planned' && focusSession?.block_id === block.id;

  // A planned block by the clock (or the focus on it); the others by what happened to them.
  function stateOf(block: PlannerTodayBlock): string {
    if (focusing(block)) return focusSession?.state === 'paused' ? '집중 일시정지' : '집중 중';
    if (block.status === 'done') return '완료';
    if (block.status === 'skipped') return '건너뜀';
    if (block.status !== 'planned') return '바뀜';
    if (Date.parse(block.end_at) <= now) return '시간 지남';
    return Date.parse(block.start_at) <= now ? '지금' : '예정';
  }

  // Focus starts from a planned block of a task that still exists; only a block not yet started can be locked or unlocked.
  const startable = (block: PlannerTodayBlock) => block.status === 'planned' && block.title !== null;
  const lockable = (block: PlannerTodayBlock) => block.status === 'planned' && Date.parse(block.start_at) > now;
  // A proposal shortens or moves an unlocked planned block not yet started, of a task that exists, and not the one being focused.
  const changeable = (block: PlannerTodayBlock) => lockable(block) && !block.locked && block.title !== null && !focusing(block);
  // Shortening needs a length on the five-minute grid below the current one.
  const shrinkable = (block: PlannerTodayBlock) => changeable(block) && Date.parse(block.end_at) - Date.parse(block.start_at) > 5 * MINUTE;

  // One action at a time; its popover closes once it is done and the pane says how it went.
  async function act(block: PlannerTodayBlock, action: () => Promise<void>) {
    if (busy) return;
    busy = true;
    error = '';
    feedback = '';
    try {
      await action();
    } catch (reason) {
      error = isStale(reason) ? STALE : plannerError(reason);
      // The day may have moved on (a block started, locked or gone elsewhere): read it again.
      if (plannerErrorCode(reason) !== null) await load();
    } finally {
      busy = false;
      const panel = document.getElementById(`today-block-${block.id}`);
      if (panel?.matches(':popover-open')) panel.hidePopover();
    }
  }

  async function start(block: PlannerTodayBlock) {
    await act(block, async () => {
      const session = await invoke<PlannerWorkSession>('planner_start_session', { session: { task_id: block.task_id, block_id: block.id } });
      feedback = `‘${session.task_title ?? title(block)}’ 집중을 시작했습니다.`;
      onfocus?.(session);
    });
  }

  // 줄이기 and 옮기기 open their dialog in place of the popover.
  function propose(kind: 'shrink' | 'reschedule', block: PlannerTodayBlock) {
    if (busy) return;
    const panel = document.getElementById(`today-block-${block.id}`);
    if (panel?.matches(':popover-open')) panel.hidePopover();
    error = '';
    feedback = '';
    proposing = { kind, block };
  }

  // Reads the day for the dialog and hands it back.
  async function reread(): Promise<PlannerToday | null> {
    await load();
    return loadFailed ? null : today;
  }

  // Closed without a change: focus goes back to its row, and a day that moved under it says so.
  async function unpropose(notice?: string) {
    const block = proposing?.block;
    proposing = null;
    if (notice) error = notice;
    await tick();
    (document.getElementById(`today-block-row-${block?.id}`) ?? heading)?.focus();
  }

  // The approved change wrote new blocks: focus the first changed one still on the pane, else the heading.
  async function approved(message: string, proposal: PlannerTodayProposal) {
    proposing = null;
    error = '';
    feedback = message;
    await load();
    await tick();
    const [first] = proposal.blocks;
    const row = first ? today?.blocks.find((block) => block.task_id === first.task_id && block.start_at === first.start_at) : undefined;
    (row ? document.getElementById(`today-block-row-${row.id}`) : heading)?.focus();
  }

  // A 다시 맞추기 proposal was approved or rejected (or a clicked alert's is gone): the pane says so and reads the day again.
  async function replanned(message: string) {
    error = '';
    feedback = message;
    await load();
    await tick();
    heading?.focus();
  }

  async function lock(block: PlannerTodayBlock) {
    const locked = !block.locked;
    await act(block, async () => {
      await invoke<PlannerBlock>('planner_set_block_lock', { id: block.id, locked, expectedVersion: block.version });
      feedback = locked ? '블록을 잠갔습니다. 일정안을 다시 만들어도 이 시간은 그대로 남습니다.' : '블록 잠금을 풀었습니다.';
      await load();
    });
  }
</script>

<section class="today-plan" aria-labelledby="today-plan-heading" aria-busy={loading || busy}>
  <div class="pane-heading">
    <h2 id="today-plan-heading" bind:this={heading} tabindex="-1">오늘의 블록</h2>
    {#if note}<span class="pane-note" class:at-risk={today?.risk.level === 'high'}>{note}</span>{/if}
    {#if today?.plans.length}<button class="text-button" onclick={() => replan.ask()}>다시 맞추기 요청</button>{/if}
  </div>
  {#if reasons.length}
    <ul class="today-risks" aria-label="오늘 일정의 위험" transition:slide>
      {#each reasons as reason, index (index)}<li><Icon name="info" size={13} />{riskText(reason)}</li>{/each}
    </ul>
  {/if}
  {#if syncTerms}
    <p class="today-sync-terms" id="today-sync-terms" transition:slide><Icon name="info" size={13} /><span>기기 동기화로 다른 기기의 학기를 받아, 기간이 겹치는 학기가 있습니다.</span>
      {#if onsemester}<button class="text-button" onclick={onsemester}>설정 › 학기 열기</button>{/if}<button class="text-button" aria-label="학기 겹침 안내 닫기" onclick={() => onsyncterms?.()}>닫기</button></p>
  {/if}
  {#if error}<p class="archive-error" role="alert">{error}</p>{/if}
  <p class="archive-feedback" role="status" aria-live="polite">{feedback}</p>
  <TodayReplan bind:this={replan} {desktop} {today} point={replanPoint} onpointed={onreplanpointed} reload={load} ondone={(message) => void replanned(message)}
    needed={syncReplan} onhandled={onsyncreplan} />
  {#if today?.blocks.length}
    {@const zone = today.time_zone}
    <ol class="today-blocks" aria-label="오늘의 블록">
      {#each today.blocks as block (block.id)}
        {@const id = `today-block-${block.id}`}
        {@const time = blockTime(block.start_at, block.end_at, zone, clock.format).time}
        {@const state = stateOf(block)}
        {@const length = durationLabel(Math.round((Date.parse(block.end_at) - Date.parse(block.start_at)) / MINUTE))}
        <li>
          <button class="event event-block" class:finished={block.status !== 'planned'} class:focusing={focusing(block)} class:pointed={pointed === block.id}
            id={`today-block-row-${block.id}`} popovertarget={id} onblur={() => { if (pointed === block.id) pointed = null; }}>
            <span class="event-bar" aria-hidden="true"></span>
            <span class="event-title"><span class="ai-mark block-mark">{time}</span> {title(block)}</span>
            <span class="event-meta">{state} · {length}{#if block.locked}{' · '}<span class="block-lock"><Icon name="lock" size={11} />잠금</span>{/if}</span>
          </button>
          <Popover {id} label={`${title(block)} 블록`}>
            <p class="popover-title">{title(block)}</p>
            <p class="block-facts">오늘 {time} · {length} · {state}{block.locked ? ' · 잠금' : ''}</p>
            {#if startable(block) || lockable(block)}
              <div class="popover-actions">
                {#if focusing(block)}
                  <button class="button small" data-autofocus onclick={() => { document.getElementById(id)?.hidePopover(); onopenfocus?.(); }}>집중 화면 열기</button>
                {:else if startable(block)}
                  <button class="button small" data-autofocus disabled={busy} onclick={() => void start(block)}>집중 시작</button>
                {/if}
                {#if lockable(block)}<button class="button secondary small" data-autofocus={!startable(block) || undefined} disabled={busy} onclick={() => void lock(block)}>{block.locked ? '잠금 풀기' : '잠그기'}</button>{/if}
                {#if shrinkable(block)}<button class="button secondary small" disabled={busy} onclick={() => propose('shrink', block)}>줄이기</button>{/if}
                {#if changeable(block)}<button class="button secondary small" disabled={busy} onclick={() => propose('reschedule', block)}>옮기기</button>{/if}
              </div>
              {#if lockable(block)}<p class="block-note">잠근 블록은 일정안을 다시 만들거나 새로 확정해도 이 시간에 그대로 남습니다.</p>{/if}
            {:else}
              <p class="block-note">{block.title === null ? '할 일이 삭제되어 이 블록으로 집중할 수 없습니다.' : '끝난 블록이라 집중을 시작하거나 잠글 수 없습니다.'}</p>
            {/if}
            {#if startable(block)}<FocusSeats {watch} id={`today-seats-${block.id}`} variant="popover" />{/if}
          </Popover>
        </li>
      {/each}
    </ol>
    {#if counts}<p class="today-counts">{counts}</p>{/if}
  {:else if today?.done_count}
    <div class="today-plan-empty">
      <p>오늘 남은 블록이 없습니다</p>
      <p class="today-counts">{counts}</p>
    </div>
  {:else if today}
    <div class="today-plan-empty">
      <p>오늘 잡힌 블록이 없습니다</p>
      {#if onplan}<button class="text-button" onclick={() => onplan({ title: '' })}>계획 세우기</button>{/if}
    </div>
  {:else if loadFailed}
    <p class="archive-error" role="alert">오늘의 블록을 불러오지 못했습니다.<button class="text-button" onclick={() => void retry()}>다시 시도</button></p>
  {:else if loading}
    <p class="loading" role="status">오늘의 블록을 불러오는 중입니다…</p>
  {/if}
</section>
{#if proposing && today}
  <TodayProposal {today} kind={proposing.kind} block={proposing.block} {changeable} reload={reread} onclose={(notice) => void unpropose(notice)}
    onapproved={(message, proposal) => void approved(message, proposal)} />
{/if}

<style>
  .today-plan { display: grid; gap: 6px; margin-bottom: 24px; }
  .today-plan .pane-heading { margin-bottom: 2px; }
  .pane-note { font-variant-numeric: tabular-nums; }
  .pane-note.at-risk { font-weight: 600; color: var(--danger); }
  .today-sync-terms { display: flex; flex-wrap: wrap; align-items: flex-start; gap: 2px 8px; margin: 0; font-size: 12px; line-height: 1.55; color: var(--text-2); word-break: keep-all; }
  .today-sync-terms :global(svg) { flex: none; margin-top: 3px; }
  .today-sync-terms span { flex: 1 1 12em; min-width: 0; }
  .today-risks { display: grid; gap: 2px; margin: 0; padding: 0; list-style: none; font-size: 12px; line-height: 1.55; color: var(--text-2); }
  .today-risks li { display: flex; align-items: flex-start; gap: 5px; word-break: keep-all; }
  .today-risks :global(svg) { flex: none; margin-top: 3px; color: var(--danger); }
  .today-plan .archive-feedback:empty { display: none; }
  .today-plan .archive-feedback, .today-plan .archive-error { margin: 0; font-size: 12px; }
  .today-blocks { display: grid; gap: 2px; margin: 0; padding: 0; list-style: none; }
  .event-block .event-bar { background: var(--accent); }
  .ai-mark.block-mark { border-color: transparent; background: var(--soft); color: var(--accent); font-variant-numeric: tabular-nums; }
  .event-block.finished .event-bar { background: var(--line-strong); }
  .event-block.finished .event-title { color: var(--muted); }
  .event-block.finished .ai-mark.block-mark { color: var(--secondary); }
  .event-block:has(+ :global(.popover:popover-open)) { background: var(--hover); }
  .event-block.focusing .event-meta { font-weight: 600; color: var(--accent); }
  .event-block.pointed { background: var(--soft); }
  .today-plan h2:focus { outline: none; }
  .block-lock { display: inline-flex; align-items: center; gap: 2px; vertical-align: -1px; }
  .block-facts { font-variant-numeric: tabular-nums; }
  .block-note { margin-top: 8px; color: var(--secondary); }
  .today-plan-empty { display: flex; flex-wrap: wrap; align-items: center; gap: 2px 8px; min-height: 30px; padding: 0 6px; font-size: 12px; color: var(--muted); }
  .today-plan-empty .text-button { font-size: 12px; }
  .today-counts { margin: 0; padding: 0 6px; font-size: 12px; color: var(--muted); font-variant-numeric: tabular-nums; }
  .today-plan-empty .today-counts { padding: 0; }
  /* The phone (PHASE6-PLAN §2.1–2.2): the pane heads Today's column (ArchiveView); its rows are 16 px
     titles at least 52 px tall, and every action is at least 44 px. */
  :global(:root[data-form=phone]) .today-plan { gap: 8px; }
  :global(:root[data-form=phone]) .today-plan .pane-heading .text-button { min-height: 44px; margin-right: -4px; padding-inline: 8px; }
  :global(:root[data-form=phone]) .event-block { min-height: 52px; align-content: center; padding-block: 8px; }
  :global(:root[data-form=phone]) .event-block .event-title { font-size: 16px; line-height: 1.45; }
  :global(:root[data-form=phone]) .event-block .event-meta { font-size: 13px; }
  :global(:root[data-form=phone]) :is(.today-risks, .today-sync-terms, .today-counts, .today-plan-empty) { font-size: 14px; }
  :global(:root[data-form=phone]) .today-plan :is(.archive-feedback, .archive-error) { font-size: 14px; }
  :global(:root[data-form=phone]) .today-plan :is(.today-plan-empty, .today-sync-terms, .archive-error) .text-button { min-height: 44px; font-size: 15px; }
  :global(:root[data-form=phone]) .popover-actions .button { min-height: 44px; padding-inline: 16px; font-size: 15px; }
</style>
