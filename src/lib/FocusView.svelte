<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { PlannerBlock, PlannerBlockPage, PlannerEstimationFeedback, PlannerReasonChip, PlannerReviewOutcome, PlannerWorkSession } from './types';
  import { clock } from './clock.svelte';
  import { wallTime } from './archive-format';
  import { blockTime, dayLabel, durationLabel, focusClock, focusCursor, focusSeconds, focusStateLabel, isStale, pausedSeconds, plannerError, plannerErrorCode, reasonChips, reviewOutcomes, reviewSummary, spanLabel, systemZone, zonedParts } from './planner';
  import FocusSeats from './FocusSeats.svelte';
  import Icon from './Icon.svelte';
  import { slide } from './motion';
  import { SeatWatch } from './seat-watch.svelte';
  import { isAndroid } from './platform';

  // 집중 (PHASE2-PLAN §2.10, R8): the page the sidebar's focus row and a
  // block's 집중 시작 open, outside the menu. It shows one session: the time
  // focused, counted from the backend's seconds, with 일시정지 / 다시 시작 and
  // 끝내기; once it is finished, the one-tap review (reason chips, then an
  // outcome that saves at once) and what the review left. A session found
  // running when Rhythm started was not paused on quitting, so the time Rhythm
  // was off counted as focus: the page says so and asks to end or keep it
  // before offering anything else. A pause or resume made elsewhere (the
  // Studium mini window) reaches the page through App's session, and while the
  // 열람실 choice 집중과 함께 쓰기 is on a running session's card holds 좌석
  // 확인 and the display room's line (FocusSeats, DECISIONS D41).
  let { request, live = null, now, stale, seats = false, onchange, onreload, onkeep, ontoday }: {
    // The session to show; a new token switches to it.
    request: { session: PlannerWorkSession | null; token: number };
    // App's session (the focus row's): a later version of the one shown replaces it.
    live?: PlannerWorkSession | null;
    // App's clock, ticking each second while this page shows, so the page and the row agree.
    now: number;
    // The id of a session an earlier run left running, until it is ended or kept.
    stale: string | null;
    // The studium extension is on: the seat row shows while its choice is.
    seats?: boolean;
    // A write's answer.
    onchange: (session: PlannerWorkSession) => void;
    // Reads the session the focus row shows again.
    onreload: () => Promise<PlannerWorkSession | null>;
    // The session left running is to go on as it is.
    onkeep: (id: string) => void;
    ontoday: () => void;
  } = $props();

  // The phone (PHASE6-PLAN §2.1, §2.11): a full-screen card with a large clock and the buttons at the
  // bottom. Android ends a backgrounded app without telling it, which is not quitting, so a session
  // counts on by the wall clock until it is paused or ended, and the page says so (DECISIONS D65).
  const phone = isAndroid;
  const DAY = 86_400_000;
  const CHANGED = '그사이 다른 곳에서 집중이 바뀌어 다시 불러왔습니다. 확인한 뒤 다시 시도해 주세요.';
  const zone = systemZone();

  let session = $state<PlannerWorkSession | null>(null);
  let block = $state<PlannerBlock | null>(null);
  let chips = $state<PlannerReasonChip[]>([]);
  let review = $state<PlannerEstimationFeedback | null>(null);
  let busy = $state(false);
  let error = $state('');
  let feedback = $state('');
  let toggle = $state<HTMLButtonElement>();
  let reviewHeading = $state<HTMLElement>();
  let resultHeading = $state<HTMLElement>();
  let mounted = true;

  let seconds = $derived(session ? focusSeconds(session, now) : 0);
  let rested = $derived(session ? pausedSeconds(session, now) : 0);
  let running = $derived(session?.state === 'active' || session?.state === 'paused');
  let leftOpen = $derived(session !== null && session.id === stale && session.state === 'active');
  let today = $derived(zonedParts(now, zone).date);
  let facts = $derived(session ? describe(session, block) : '');
  let summary = $derived(review ? reviewSummary(review) : null);

  $effect(() => {
    const next = request.session;
    void request.token;
    untrack(() => show(next));
  });

  // A session changed elsewhere (planner://session-changed, App) since this page last wrote it.
  $effect(() => {
    const next = live;
    untrack(() => {
      if (next && session && next.id === session.id && next.version > session.version) session = next;
    });
  });

  const watch = new SeatWatch();
  $effect(() => {
    if (seats) return untrack(() => watch.open());
  });

  onMount(() => () => { mounted = false; });

  function show(next: PlannerWorkSession | null, clear = true) {
    session = next;
    block = null;
    chips = [];
    review = null;
    if (clear) {
      error = '';
      feedback = '';
    }
    if (next?.block_id) void readBlock(next, next.block_id);
  }

  // The block a session started from, for its time; the page works without it (a block replaced since is not found).
  async function readBlock(from: PlannerWorkSession, id: string) {
    const start = Date.parse(from.started_at);
    const query = { from: new Date(start - DAY).toISOString(), to: new Date(start + DAY).toISOString(), limit: 500 };
    try {
      let cursor: string | null = null;
      let pages = 0;
      do {
        const page: PlannerBlockPage = await invoke<PlannerBlockPage>('planner_list_blocks', { query: cursor ? { ...query, cursor } : query });
        const found = page.items.find((item) => item.id === id);
        if (found) {
          if (mounted && session?.id === from.id) block = found;
          return;
        }
        cursor = page.next_cursor;
      } while (cursor && ++pages < 10);
    } catch { /* Only the block's time is missing. */ }
  }

  // "오후 2:10", with the day when it is not today.
  function moment(instant: number): string {
    const { date, time } = zonedParts(instant, zone);
    const wall = wallTime(time, clock.format);
    return date === today ? wall : `${dayLabel(date)} ${wall}`;
  }

  function describe(current: PlannerWorkSession, from: PlannerBlock | null): string {
    const started = Date.parse(current.started_at);
    const parts = [current.ended_at ? `${moment(started)}에 시작해 ${moment(Date.parse(current.ended_at))}에 끝냄` : `${moment(started)}에 시작`];
    if (from) {
      const { date, time } = blockTime(from.start_at, from.end_at, zone, clock.format);
      const length = durationLabel(Math.round((Date.parse(from.end_at) - Date.parse(from.start_at)) / 60_000));
      parts.push(`블록 ${date === today ? '' : `${dayLabel(date)} `}${time} (${length})`);
    }
    return parts.join(' · ');
  }

  // One write at a time; the buttons stay enabled (a disabled one would drop the keyboard focus) and a press while busy does nothing.
  // A session that moved on elsewhere is read again; `follow` shows what the row shows now when it is another one.
  async function run(action: () => Promise<void>, follow = true) {
    if (busy || !session) return;
    busy = true;
    error = '';
    feedback = '';
    try {
      await action();
    } catch (reason) {
      error = isStale(reason) ? CHANGED : plannerError(reason);
      const code = plannerErrorCode(reason);
      if (follow && (code === 'version_conflict' || code === 'not_found' || code === 'session_state_conflict')) await reread(true);
      // Another session is active: the row shows it, this one stays as it was.
      else if (code === 'active_session_exists') await reread(false);
    } finally {
      busy = false;
    }
  }

  async function reread(follow: boolean) {
    const shown = session;
    try {
      const fresh = await onreload();
      if (!mounted || session !== shown || !shown) return;
      if (fresh?.id === shown.id) session = fresh;
      else if (follow) show(fresh, false);
    } catch { /* The message above already says the write did not go through. */ }
  }

  function accept(next: PlannerWorkSession) {
    if (!mounted) return;
    session = next;
    onchange(next);
  }

  function pauseOrResume() {
    const current = session;
    if (!current) return;
    const pausing = current.state === 'active';
    void run(async () => {
      const next = await invoke<PlannerWorkSession>(pausing ? 'planner_pause_session' : 'planner_resume_session', { id: current.id, expectedVersion: current.version });
      accept(next);
      feedback = pausing ? '집중을 잠시 멈췄습니다. 멈춘 시간은 집중한 시간에 넣지 않습니다.' : '집중을 다시 시작했습니다.';
    });
  }

  function finish() {
    const current = session;
    if (!current) return;
    void run(async () => {
      const next = await invoke<PlannerWorkSession>('planner_complete_session', { id: current.id, expectedVersion: current.version });
      accept(next);
      feedback = next.block_id ? '집중을 끝냈습니다. 블록을 완료로 표시했습니다.' : '집중을 끝냈습니다.';
      await tick();
      reviewHeading?.focus();
    });
  }

  async function keep() {
    if (!session) return;
    onkeep(session.id);
    feedback = '집중을 이어 갑니다.';
    await tick();
    toggle?.focus();
  }

  function pick(chip: PlannerReasonChip) {
    const chosen = chips.includes(chip) ? chips.filter((item) => item !== chip) : [...chips, chip];
    chips = reasonChips.map((item) => item.id).filter((id) => chosen.includes(id));
  }

  // One tap saves the review; the chips picked before it go with it. A review does not move the session's version.
  function send(outcome: PlannerReviewOutcome) {
    const current = session;
    if (!current) return;
    void run(async () => {
      const result = await invoke<PlannerEstimationFeedback>('planner_review_session', { id: current.id, review: { outcome, reason_chips: chips }, expectedVersion: current.version });
      if (!mounted || session !== current) return;
      review = result;
      await tick();
      resultHeading?.focus();
    }, false);
  }
</script>

<div class="focus-view" aria-busy={busy}>
  {#if session}
    <section class="focus-session" class:running={phone && running} aria-labelledby="focus-title">
      <p class="focus-state">{leftOpen ? '확인 필요' : focusStateLabel(session)}</p>
      <h2 id="focus-title" class="focus-title">{session.task_title ?? '삭제된 할 일'}</h2>
      <p class="focus-facts">{facts}</p>
      {#if running && !session.this_device}<p class="focus-facts" id="focus-elsewhere">다른 기기에서 시작한 집중입니다. 여기서 일시정지하거나 끝내면 기기 동기화로 그 기기에도 전해집니다.</p>{/if}
      <p class="focus-timer" role="timer" aria-label="집중한 시간">{focusClock(seconds)}</p>
      {#if rested >= 60}<p class="focus-facts">쉰 시간 {spanLabel(Math.floor(rested / 60))}</p>{/if}
      {#if phone && running && session.this_device}<p class="focus-facts" id="focus-phone-note">앱을 닫아도 일시정지하거나 끝낼 때까지 집중한 시간을 셉니다.</p>{/if}
      {#if leftOpen}
        <div class="banner focus-left-open" role="group" aria-labelledby="focus-left-open-title" transition:slide>
          <Icon name="warning" />
          <div>
            <strong id="focus-left-open-title">지난번 집중이 멈추지 않은 채 남아 있습니다</strong>
            <p>Rhythm이 꺼질 때 집중을 멈추지 못해, 마지막 기록({moment(focusCursor(session))}) 뒤로 꺼져 있던 시간도 집중한 시간에 들어갔습니다. 이 시간은 뺄 수 없습니다. 지금 끝내거나 이어 가 주세요.</p>
            <div class="focus-actions">
              <button class="button" onclick={finish}>끝내기</button>
              <button class="button secondary" onclick={() => void keep()}>이어 가기</button>
            </div>
          </div>
        </div>
      {:else if running}
        <div class="focus-actions">
          <button class="button" bind:this={toggle} onclick={pauseOrResume}>{session.state === 'active' ? '일시정지' : '다시 시작'}</button>
          <button class="button secondary" onclick={finish}>끝내기</button>
        </div>
        <FocusSeats {watch} id="focus-seats" />
      {/if}
    </section>
    {#if session.state === 'completed'}
      {#if review && summary}
        <section class="focus-review" aria-labelledby="focus-result-heading" in:slide>
          <h2 id="focus-result-heading" class="focus-review-title" tabindex="-1" bind:this={resultHeading}>회고를 남겼습니다</h2>
          <p class="focus-result">{summary.figures}</p>
          {#if summary.note}<p class="muted">{summary.note}</p>{/if}
        </section>
      {:else}
        <section class="focus-review" aria-labelledby="focus-review-heading" in:slide>
          <h2 id="focus-review-heading" class="focus-review-title" tabindex="-1" bind:this={reviewHeading}>이번 집중은 어땠나요?</h2>
          <p class="muted">결과를 누르면 바로 저장합니다. 영향을 준 것은 고르지 않아도 됩니다.</p>
          <p class="field-label" id="focus-reasons-label">영향을 준 것 (선택)</p>
          <div class="focus-chips" role="group" aria-labelledby="focus-reasons-label">
            {#each reasonChips as chip (chip.id)}
              <button class="chip" aria-pressed={chips.includes(chip.id)} onclick={() => pick(chip.id)}>{chip.label}</button>
            {/each}
          </div>
          <p class="field-label" id="focus-outcome-label">결과</p>
          <div class="focus-actions" role="group" aria-labelledby="focus-outcome-label">
            {#each reviewOutcomes as outcome (outcome.id)}
              <button class="button secondary" onclick={() => send(outcome.id)}>{outcome.label}</button>
            {/each}
          </div>
        </section>
      {/if}
    {/if}
    {#if error}<p class="archive-error" role="alert">{error}</p>{/if}
    <p class="archive-feedback" role="status" aria-live="polite">{feedback}</p>
    {#if !phone}<p><button class="text-button" onclick={ontoday}>오늘로 돌아가기</button></p>{/if}
  {:else}
    <div class="empty-state focus-empty">
      <span class="empty-icon"><Icon name="clock" size={30} /></span>
      <h2>진행 중인 집중이 없습니다</h2>
      <p>오늘의 블록을 누르고 집중 시작을 고르면 여기서 집중한 시간을 잽니다.</p>
      {#if error}<p class="archive-error" role="alert">{error}</p>{/if}
      <button class="button secondary" onclick={ontoday}>오늘 열기 <Icon name="arrow" size={16} /></button>
    </div>
  {/if}
</div>

<style>
  .focus-view { display: grid; gap: 14px; max-width: 560px; }
  .focus-session { display: grid; gap: 4px; padding: 22px 24px 20px; border: 1px solid var(--line); border-radius: 10px; background: var(--surface); }
  .focus-state { font-size: 12px; font-weight: 600; color: var(--secondary); }
  .focus-title { font-size: 20px; font-weight: 700; line-height: 1.35; overflow-wrap: anywhere; }
  .focus-facts { font-size: 12.5px; line-height: 1.6; color: var(--secondary); font-variant-numeric: tabular-nums; word-break: keep-all; }
  .focus-timer { margin: 14px 0 2px; font-size: 56px; font-weight: 300; line-height: 1; letter-spacing: -0.02em; font-variant-numeric: tabular-nums; }
  .focus-actions { display: flex; flex-wrap: wrap; gap: 8px; margin-top: 14px; }
  .focus-left-open { margin: 14px 0 0; border-radius: 8px; }
  .focus-left-open > div { display: grid; gap: 2px; min-width: 0; }
  .focus-left-open p { word-break: keep-all; }
  .focus-left-open .focus-actions { margin-top: 10px; }
  .focus-review { display: grid; gap: 6px; padding: 4px 4px 0; }
  .focus-review-title { font-size: 15px; font-weight: 650; }
  .focus-review-title:focus { outline: none; }
  .focus-review .field-label { margin-top: 8px; color: var(--secondary); }
  .focus-review .focus-actions { margin-top: 2px; }
  .focus-chips { display: flex; flex-wrap: wrap; gap: 6px; }
  .focus-chips .chip { border: 1px solid var(--line-strong); }
  .focus-chips .chip[aria-pressed=true] { border-color: transparent; }
  .focus-result { font-size: 13px; font-variant-numeric: tabular-nums; }
  .focus-view .archive-feedback:empty { display: none; }
  .focus-view .archive-feedback, .focus-view .archive-error { margin: 0; padding-block: 0; }
  .focus-empty { min-height: 0; padding: 48px 24px 40px; }
  .focus-empty .archive-error { margin-top: 12px; }
  @media (max-width: 640px) {
    .focus-session { padding: 18px 16px 16px; }
    .focus-timer { font-size: 44px; }
  }
  /* The phone (PHASE6-PLAN §2.1): a running session's card fills the page above the tabs, its clock
     large in the middle and its buttons last, where the thumb reaches; 오늘 is a tab and the back
     button away. The review's chips and outcomes are as easy to reach. */
  :global(:root[data-form=phone]) .focus-view { display: flex; flex-direction: column; max-width: none; min-height: calc(100svh - var(--safe-top) - var(--dock) - 96px); }
  :global(:root[data-form=phone]) .focus-session { padding: 20px 18px 18px; }
  :global(:root[data-form=phone]) .focus-session.running { display: flex; flex: 1 0 auto; flex-direction: column; }
  :global(:root[data-form=phone]) .focus-state { font-size: 14px; }
  :global(:root[data-form=phone]) .focus-title { font-size: 22px; }
  :global(:root[data-form=phone]) .focus-facts { font-size: 14px; }
  :global(:root[data-form=phone]) .focus-session.running .focus-timer { margin: auto 0; padding: 28px 0; font-size: clamp(56px, 20vw, 88px); text-align: center; }
  :global(:root[data-form=phone]) .focus-session.running > .focus-actions { order: 1; display: grid; grid-template-columns: 1fr 1fr; gap: 10px; margin-top: 18px; }
  :global(:root[data-form=phone]) .focus-actions .button { min-height: 52px; font-size: 16px; }
  :global(:root[data-form=phone]) .focus-review { gap: 8px; padding: 4px 0 0; }
  :global(:root[data-form=phone]) .focus-review-title { font-size: 18px; }
  :global(:root[data-form=phone]) .focus-review .focus-actions { display: grid; grid-template-columns: repeat(auto-fit, minmax(96px, 1fr)); gap: 8px; }
  :global(:root[data-form=phone]) .focus-chips { gap: 8px; }
  :global(:root[data-form=phone]) .focus-chips .chip { height: 44px; padding: 0 14px; border-radius: 22px; font-size: 14px; }
  :global(:root[data-form=phone]) .focus-result { font-size: 15px; }
</style>
