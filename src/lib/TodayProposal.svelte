<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { PlannerError, PlannerPlan, PlannerPlanVersion, PlannerTask, PlannerToday, PlannerTodayBlock, PlannerTodayProposal, PlannerViolation } from './types';
  import { clock } from './clock.svelte';
  import { addDays, blockTime, dayLabel, DEFAULT_SESSION, durationLabel, plannerError, plannerErrorCode, violationText, zonedInstant, zonedParts, type PlanWords } from './planner';
  import { slide } from './motion';
  import { isAndroid } from './platform';
  import SheetClose from './SheetClose.svelte';

  // 줄이기·옮기기 (PHASE2-PLAN C8, SERVER-SPEC §6.2), the dialog 오늘의 블록 opens
  // on a block: pick how to change it, see the change before and after, then
  // approve it. Shortening keeps the start; moving takes some of the day's blocks
  // of one plan (DECISIONS D33) to the next free time or from a chosen day on.
  // The proposal changes nothing until it is approved, and it is made against the
  // version of the blocks' plan; a refusal reads the day again, and once none of
  // the blocks can be changed any more the dialog closes and the pane says why.
  let { today, kind, block, changeable, reload, onclose, onapproved }: {
    // The day as the pane holds it; it follows the pane's reads.
    today: PlannerToday;
    kind: 'shrink' | 'reschedule';
    // The block the dialog was opened on.
    block: PlannerTodayBlock;
    // Whether a block of the day can still be shortened or moved.
    changeable: (block: PlannerTodayBlock) => boolean;
    // Reads the day again; null when that failed.
    reload: () => Promise<PlannerToday | null>;
    // Closed without a change; `notice` says why when the day moved under it.
    onclose: (notice?: string) => void;
    // The change is approved: what changed, in words, and the proposal it was.
    onapproved: (message: string, proposal: PlannerTodayProposal, version: PlannerPlanVersion) => void;
  } = $props();

  // The phone shows the dialog as a full-screen sheet (app.css .sheet) with 닫기 in its title bar in place
  // of the footer's (PHASE6-PLAN §2.1).
  const phone = isAndroid;

  const MINUTE = 60_000;
  const CHANGED = '그사이 다른 곳에서 계획이 바뀌어 오늘을 다시 불러왔습니다. 확인한 뒤 다시 미리 보기를 눌러 주세요.';
  const HOURS = '그사이 가용 시간이나 약속이 바뀌어 이 변경은 확정할 수 없습니다. 다시 미리 보기를 눌러 주세요.';
  const GONE = '고른 블록이 그사이 시작했거나 바뀌어 더는 바꿀 수 없습니다.';

  let dialog: HTMLDialogElement;
  // 닫기: the footer's on the desktop, the title bar's × on the phone.
  let footClose = $state<HTMLElement | null>(null);
  let sheetClose = $state<HTMLButtonElement | null>(null);
  let closeButton = $derived(phone ? sheetClose : footClose);
  let firstField = $state<HTMLElement | null>(null);
  let previewHeading = $state<HTMLElement | null>(null);
  let stage = $state<'choose' | 'preview'>('choose');
  let busy = $state(false);
  let closing = false;
  let error = $state('');
  let violations = $state<PlannerViolation[]>([]);
  let proposal = $state<PlannerTodayProposal | null>(null);
  // What the change asked for, kept for the words once it is approved.
  let asked = { kind: 'shrink' as 'shrink' | 'reschedule', minutes: 0 };

  // The day's blocks by id, as last read.
  let byId = $derived(new Map(today.blocks.map((line) => [line.id, line])));
  let current = $derived(byId.get(block.id) ?? block);
  let length = $derived(Math.round((Date.parse(current.end_at) - Date.parse(current.start_at)) / MINUTE));
  // The open tasks, read when the dialog opens: their titles name the tasks a refusal is about (the day
  // shows three blocks at most), and a split task's blocks stay within its sessions (the scheduler's H5), so
  // a shortening is not offered what that refuses. A task done in one go is asked about too: the scheduler
  // splits one longer than the focus limits, into sessions of at least the default's half hour with the
  // limits this app offers (planning::session_bounds), and then a block of it can be shortened; the backend
  // says when the task's time must stay in one block.
  let tasks = $state<PlannerTask[]>([]);
  let task = $derived(tasks.find((item) => item.id === block.task_id) ?? null);
  let shortest = $derived(task ? (task.splittable ? task.session ?? DEFAULT_SESSION : DEFAULT_SESSION).min_minutes : 5);
  // A refusal because a task done in one go must keep its whole time in one block.
  let whole = $derived(violations.some((violation) => violation.message_code === 'h5_unsplittable_single_block'));
  // Shorter lengths on the five-minute grid down to the shortest session, longest first.
  let lengths = $derived(Array.from({ length: Math.floor((length - 1) / 5) }, (_, index) => (Math.floor((length - 1) / 5) - index) * 5)
    .filter((minutes) => minutes >= shortest));
  let target = $state(0);
  // A move takes blocks of the opening block's plan only.
  let movable = $derived(today.blocks.filter((line) => line.plan.id === block.plan.id && changeable(line)));
  let others = $derived(today.blocks.some((line) => line.plan.id !== block.plan.id && changeable(line)));
  let picked = $state<string[]>([]);
  let chosen = $derived(kind === 'shrink' ? (changeable(current) && byId.has(block.id) ? [block.id] : []) : movable.map((line) => line.id).filter((id) => picked.includes(id)));
  // Where a move looks: the next free time after each block, or from the start of a day inside the plan's horizon.
  let where = $state<'next' | 'day'>('next');
  let toDate = $state('');
  let firstDay = $state('');
  let lastDay = $state<string | null>(null);
  // A horizon without a whole day ahead leaves only the next free time.
  let noDay = $derived(lastDay !== null && firstDay > lastDay);
  let words = $derived<PlanWords>({ zone: today.time_zone, format: clock.format, title: (id) => today.blocks.find((line) => line.task_id === id)?.title ?? tasks.find((item) => item.id === id)?.title ?? undefined });
  // Whether 미리 보기 can ask; a request in flight is refused by `busy` alone, so the focused button keeps its focus.
  let ready = $derived(chosen.length > 0 && (kind === 'shrink' ? lengths.includes(target) : where === 'next' || (toDate !== '' && toDate >= firstDay && (lastDay === null || toDate <= lastDay))));

  onMount(() => {
    pickLength();
    picked = [block.id];
    firstDay = today.date;
    dialog.showModal();
    void tick().then(() => firstField?.focus());
    if (kind === 'reschedule') void bounds();
    void readTasks();
  });

  // Half an hour off when the block is long enough, else the least that can go.
  function pickLength() {
    if (!lengths.includes(target)) target = lengths.find((minutes) => minutes <= length - 30) ?? lengths[0] ?? 0;
  }

  // Without the tasks (a failed read, a task done meanwhile) the backend alone says what cannot be.
  async function readTasks() {
    try {
      tasks = await invoke<PlannerTask[]>('planner_list_open_tasks');
    } catch {
      return;
    }
    if (kind !== 'shrink') return;
    pickLength();
    if (closing || lengths.length) return;
    await tick();
    closeButton?.focus();
  }

  // The days a move can start from: whole days inside the plan's horizon, from today on.
  async function bounds() {
    try {
      const plan = await invoke<PlannerPlan>('planner_get_plan', { id: block.plan.id });
      const zone = plan.time_zone;
      const start = zonedParts(Date.parse(plan.horizon.start), zone).date;
      const first = Date.parse(zonedInstant(start, '00:00', zone)) >= Date.parse(plan.horizon.start) ? start : addDays(start, 1);
      firstDay = first > today.date ? first : today.date;
      lastDay = addDays(zonedParts(Date.parse(plan.horizon.end), zone).date, -1);
    } catch {
      // Without the horizon any day from today can be asked for; the backend says when it is outside.
    }
    const tomorrow = addDays(today.date, 1);
    toDate = tomorrow >= firstDay ? tomorrow : firstDay;
    if (lastDay !== null && toDate > lastDay) toDate = '';
  }

  function dayWords(date: string): string {
    if (date === today.date) return '오늘';
    return date === addDays(today.date, 1) ? '내일' : dayLabel(date);
  }

  function span(start: string, end: string): string {
    const { date, time } = blockTime(start, end, today.time_zone, clock.format);
    return `${dayWords(date)} ${time} · ${durationLabel(Math.round((Date.parse(end) - Date.parse(start)) / MINUTE))}`;
  }

  function titleOf(line: { title: string | null }): string {
    return line.title ?? '삭제된 할 일';
  }

  function toggle(id: string, on: boolean) {
    picked = on ? [...picked.filter((item) => item !== id), id] : picked.filter((item) => item !== id);
  }

  async function propose(event: SubmitEvent) {
    event.preventDefault();
    if (!ready || busy) return;
    const ids = chosen;
    const first = byId.get(ids[0])!;
    busy = true;
    error = '';
    violations = [];
    try {
      asked = { kind, minutes: target };
      proposal = kind === 'shrink'
        ? await invoke<PlannerTodayProposal>('planner_shrink_today', { shrink: { date: today.date, block_id: first.id, target_min: target }, expectedVersion: first.plan.version })
        : await invoke<PlannerTodayProposal>('planner_reschedule_today', {
          reschedule: { date: today.date, block_ids: ids, ...(where === 'day' ? { to_date: toDate } : {}) }, expectedVersion: first.plan.version,
        });
      if (closing) return;
      stage = 'preview';
      await tick();
      previewHeading?.focus();
    } catch (reason) {
      await refused(reason);
    } finally {
      busy = false;
    }
  }

  async function approve() {
    const open = proposal;
    if (!open || busy) return;
    busy = true;
    error = '';
    violations = [];
    let back = false;
    try {
      const version = await invoke<PlannerPlanVersion>('planner_approve_today_proposal', { id: open.id, availabilityVersion: open.availability_version });
      closing = true;
      if (dialog.open) dialog.close();
      onapproved(approvedWords(open), open, version);
    } catch (reason) {
      // A failure outside the planner leaves the proposal as it was: approving again may work.
      if (plannerErrorCode(reason) === null || plannerErrorCode(reason) === 'internal_error') {
        error = plannerError(reason);
        return;
      }
      // Anything else ends this proposal: back to choosing, over the day as it is now.
      proposal = null;
      stage = 'choose';
      back = true;
      await refused(reason);
    } finally {
      busy = false;
    }
    // The choice takes focus once its fields are enabled again.
    if (back && !closing) {
      await tick();
      firstField?.focus();
    }
  }

  // Says why a proposal or its approval was refused; unless only the change itself broke a rule, the day is read again.
  async function refused(reason: unknown) {
    const code = plannerErrorCode(reason);
    error = code === 'version_conflict' ? CHANGED : code === 'availability_changed' ? HOURS : plannerError(reason);
    violations = code === 'constraint_violation' ? (reason as PlannerError).violations ?? [] : [];
    if (code === null || code === 'constraint_violation') return;
    const day = await reload();
    if (closing || !day) return;
    const still = day.blocks.filter((line) => changeable(line) && (kind === 'shrink' ? line.id === block.id : line.plan.id === block.plan.id && picked.includes(line.id)));
    if (!still.length) close(code === 'version_conflict' ? GONE : error);
  }

  function approvedWords(open: PlannerTodayProposal): string {
    const [first] = open.blocks;
    const title = first ? titleOf(first) : '';
    if (open.kind === 'shrink') return `‘${title}’ 블록을 ${durationLabel(asked.minutes)}으로 줄였습니다.`;
    return open.blocks.length > 1 ? `블록 ${open.blocks.length}개를 옮겼습니다.` : `‘${title}’ 블록을 옮겼습니다.`;
  }

  function close(notice?: string) {
    if (closing) return;
    closing = true;
    if (dialog.open) dialog.close();
    onclose(notice);
  }
</script>

<!-- Escape closes it like 닫기 (a pending proposal changes nothing) and never reaches the reader behind. -->
<dialog bind:this={dialog} class="today-proposal sheet" aria-labelledby="today-proposal-title" aria-busy={busy}
  oncancel={(event) => { event.preventDefault(); if (!busy) close(); }}
  onclose={() => close()}
  onkeydown={(event) => { if (event.key === 'Escape') event.stopPropagation(); }}>
  <header class="proposal-head sheet-head">
    <h2 id="today-proposal-title">{kind === 'shrink' ? '블록 줄이기' : '블록 옮기기'}</h2>
    <SheetClose bind:button={sheetClose} disabled={busy} onclick={() => close()} />
  </header>

  {#snippet messages()}
    {#if error}<p class="archive-error" role="alert">{error}</p>{/if}
    {#if violations.length}
      <ul class="proposal-violations" aria-label="맞지 않는 조건" transition:slide>
        {#each violations as violation, index (index)}<li>{violationText(violation, words)}</li>{/each}
      </ul>
      {#if whole}<p class="proposal-note">할 일의 자세히에서 ‘여러 번에 나눠서 해도 됨’을 켜면 이 할 일의 블록을 줄일 수 있습니다.</p>{/if}
    {/if}
  {/snippet}

  {#if stage === 'choose'}
    <form class="proposal-stage" onsubmit={propose} novalidate>
      <div class="proposal-body sheet-body">
        {#if kind === 'shrink'}
          <p class="proposal-block"><strong>{titleOf(current)}</strong>{' '}<span>{span(current.start_at, current.end_at)}</span></p>
          {#if !lengths.length}
            <p class="proposal-blocked">한 번에 할 최소 시간이 {durationLabel(shortest)}이라 이 블록은 더 줄일 수 없습니다.</p>
          {:else}
            <label class="proposal-field">
              <span class="field-label">줄인 뒤 길이</span>
              <select bind:this={firstField} bind:value={target} disabled={busy}>
                {#each lengths as minutes (minutes)}<option value={minutes}>{durationLabel(minutes)} · {durationLabel(length - minutes)} 줄임</option>{/each}
              </select>
            </label>
            <p class="proposal-note">시작 시각은 그대로이고 줄인 만큼 일찍 끝납니다. 줄인 시간은 다른 블록에 다시 넣지 않습니다.</p>
          {/if}
        {:else}
          {#if movable.length > 1}
            <fieldset class="proposal-group">
              <legend class="field-label">옮길 블록</legend>
              {#each movable as line, index (line.id)}
                {@const time = blockTime(line.start_at, line.end_at, today.time_zone, clock.format).time}
                <label class="proposal-check">
                  {#if index === 0}
                    <input bind:this={firstField} type="checkbox" checked={picked.includes(line.id)} disabled={busy} onchange={(event) => toggle(line.id, event.currentTarget.checked)} />
                  {:else}
                    <input type="checkbox" checked={picked.includes(line.id)} disabled={busy} onchange={(event) => toggle(line.id, event.currentTarget.checked)} />
                  {/if}
                  <span>{time} {titleOf(line)}</span>
                </label>
              {/each}
            </fieldset>
          {:else}
            <p class="proposal-block"><strong>{titleOf(current)}</strong>{' '}<span>{span(current.start_at, current.end_at)}</span></p>
          {/if}
          {#if others}<p class="proposal-note">다른 계획의 블록은 따로 옮겨 주세요.</p>{/if}
          <fieldset class="proposal-group">
            <legend class="field-label">옮길 곳</legend>
            <label class="proposal-check">
              {#if movable.length > 1}
                <input type="radio" name="today-proposal-where" value="next" bind:group={where} disabled={busy} />
              {:else}
                <input bind:this={firstField} type="radio" name="today-proposal-where" value="next" bind:group={where} disabled={busy} />
              {/if}
              <span>가장 가까운 빈 시간</span>
            </label>
            <label class="proposal-check">
              <input type="radio" name="today-proposal-where" value="day" bind:group={where} disabled={busy || noDay} />
              <span>날짜를 정해서</span>
            </label>
            <label class="proposal-field proposal-day">
              <span class="field-label">시작할 날짜</span>
              <input type="date" bind:value={toDate} min={firstDay} max={lastDay ?? undefined} disabled={busy || where !== 'day'} />
            </label>
          </fieldset>
          <p class="proposal-note">{where === 'day' ? '그날 0시부터 빈 시간을 찾고, 자리가 없으면 다음 날로 넘어갑니다.' : '블록마다 지금 자리보다 뒤에서 쉬는 시간과 하루 집중 한도를 지키는 가장 가까운 빈 시간으로 옮깁니다.'} 길이는 그대로입니다.</p>
        {/if}
        {@render messages()}
      </div>
      <div class="proposal-foot sheet-foot">
        <button type="button" class="button secondary small sheet-dismiss" bind:this={footClose} disabled={busy} onclick={() => close()}>닫기</button>
        <button class="button small" disabled={!ready}>미리 보기</button>
      </div>
    </form>
  {:else if proposal}
    <div class="proposal-stage">
      <div class="proposal-body sheet-body">
        <h3 class="proposal-title" bind:this={previewHeading} tabindex="-1">바뀌는 내용을 확인해 주세요</h3>
        <ul class="proposal-changes" aria-label="바뀌는 블록">
          {#each proposal.blocks as change (change.block_id)}
            {@const before = byId.get(change.block_id)}
            <li>
              <strong>{titleOf(change)}</strong>
              {#if before}<span class="proposal-before"><span class="proposal-label">지금</span>{' '}{span(before.start_at, before.end_at)}</span>{/if}
              <span class="proposal-after"><span class="proposal-label">바꾼 뒤</span>{' '}{span(change.start_at, change.end_at)}</span>
            </li>
          {/each}
        </ul>
        {#if proposal.kind === 'shrink'}<p class="proposal-note">줄인 시간은 다른 블록에 다시 넣지 않습니다. 이 계획의 다른 블록은 그대로입니다.</p>
        {:else}<p class="proposal-note">이 계획의 다른 블록은 그대로입니다.</p>{/if}
        {@render messages()}
      </div>
      <div class="proposal-foot sheet-foot">
        <button type="button" class="button secondary small sheet-dismiss" disabled={busy} onclick={() => close()}>닫기</button>
        <div class="proposal-foot-end">
          <button type="button" class="button secondary small" disabled={busy} onclick={async () => { proposal = null; stage = 'choose'; error = ''; violations = []; await tick(); firstField?.focus(); }}>다시 고르기</button>
          <button type="button" class="button small" onclick={() => void approve()}>이대로 확정</button>
        </div>
      </div>
    </div>
  {/if}
</dialog>

<style>
  .today-proposal { width: min(480px, calc(100vw - 32px)); max-width: none; max-height: calc(100vh - 48px); margin: auto; padding: 0; border: 1px solid var(--line-strong); border-radius: 10px; background: var(--surface); color: var(--text); box-shadow: 0 10px 32px rgb(0 0 0 / .14), 0 1px 3px rgb(0 0 0 / .08); }
  :global(:root[data-theme=dark]) .today-proposal { box-shadow: 0 10px 32px rgb(0 0 0 / .45), 0 1px 3px rgb(0 0 0 / .3); }
  .today-proposal[open] { display: flex; flex-direction: column; }
  .today-proposal::backdrop { background: rgb(0 0 0 / .28); }
  .proposal-head { padding: 18px 22px 14px; border-bottom: 1px solid var(--line); }
  .proposal-head h2 { font-size: 17px; font-weight: 700; }
  /* An auto basis, as in PlanFlow: a 0% one collapses the auto-height dialog in WebKitGTK. */
  .proposal-stage { display: flex; flex-direction: column; min-height: 0; flex: 1 1 auto; }
  .proposal-body { display: grid; gap: 12px; align-content: start; min-height: 0; overflow-y: auto; padding: 16px 22px; font-size: 13px; }
  .proposal-title { font-size: 15px; font-weight: 650; }
  .proposal-title:focus { outline: none; }
  .proposal-block, .proposal-changes li { display: grid; gap: 2px; font-variant-numeric: tabular-nums; }
  .proposal-block span, .proposal-before { font-size: 12.5px; color: var(--secondary); }
  .proposal-field { display: grid; gap: 4px; justify-items: start; }
  .proposal-field .field-label, .proposal-group legend { margin: 0 0 2px; color: var(--secondary); }
  .proposal-field select, .proposal-field input { max-width: 100%; font: inherit; font-size: 13px; color: var(--text); background: var(--field); border: 1px solid var(--line-strong); border-radius: 6px; padding: 4px 8px; }
  .proposal-group { display: grid; gap: 6px; margin: 0; padding: 0; border: 0; }
  .proposal-check { display: flex; align-items: center; gap: 6px; font-variant-numeric: tabular-nums; }
  .proposal-day { margin-left: 22px; }
  .proposal-blocked { font-size: 12.5px; color: var(--danger); line-height: 1.6; word-break: keep-all; }
  .proposal-note { font-size: 12.5px; color: var(--secondary); line-height: 1.6; word-break: keep-all; }
  .proposal-changes { display: grid; gap: 10px; margin: 0; padding: 0; list-style: none; }
  .proposal-changes li { padding: 8px 10px; border: 1px solid var(--line); border-radius: 8px; background: var(--pane); }
  .proposal-after { font-size: 12.5px; font-weight: 600; color: var(--text); }
  .proposal-label { display: inline-block; min-width: 46px; margin-right: 6px; font-weight: 400; color: var(--muted); }
  .proposal-violations { display: grid; gap: 2px; margin-top: -6px; padding-left: 16px; list-style: disc; font-size: 12.5px; color: var(--danger); line-height: 1.55; }
  .proposal-body .archive-error { margin: 0; font-size: 12.5px; }
  .proposal-foot { display: flex; justify-content: space-between; gap: 8px; padding: 12px 22px; border-top: 1px solid var(--line); }
  .proposal-foot-end { display: flex; gap: 8px; }
  @media (max-width: 640px) {
    .proposal-head, .proposal-body, .proposal-foot { padding-left: 16px; padding-right: 16px; }
  }
  /* The phone (app.css .sheet): a full-screen sheet with the × on top and the main buttons sharing the
     bottom; the type two steps up and the choices a thumb's height. */
  :global(:root[data-form=phone]) .proposal-body { gap: 14px; }
  :global(:root[data-form=phone]) .proposal-title { font-size: 17px; }
  :global(:root[data-form=phone]) :is(.proposal-block span, .proposal-before, .proposal-after, .proposal-note, .proposal-blocked, .proposal-violations, .proposal-body .archive-error) { font-size: 14px; }
  :global(:root[data-form=phone]) :is(.proposal-field .field-label, .proposal-group legend) { font-size: 14px; }
  :global(:root[data-form=phone]) .proposal-check { min-height: 44px; gap: 10px; }
  :global(:root[data-form=phone]) .proposal-check input { margin: 0; }
  :global(:root[data-form=phone]) .proposal-day { margin-left: 30px; }
</style>
