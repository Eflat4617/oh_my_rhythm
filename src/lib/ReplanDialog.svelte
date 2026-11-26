<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { PlannerError, PlannerPlanVersion, PlannerReplanProposal, PlannerReplanReason, PlannerTask, PlannerTodayPlan, PlannerViolation } from './types';
  import { clock } from './clock.svelte';
  import { addDays, blockTime, dayLabel, durationLabel, instantLabel, plannerError, plannerErrorCode, violationText, type PlanWords } from './planner';
  import { flagTexts, reasonLabels, replanDays, replanDiff, retryInstant, slackText, stateTexts, triggerLabels, triggerTexts, type ReplanSpan } from './replan';
  import Icon from './Icon.svelte';
  import SheetClose from './SheetClose.svelte';
  import { slide } from './motion';

  // 다시 맞추기 (PHASE3-PLAN §2.7, C16), the dialog 오늘의 블록 opens on a pending
  // proposal or a clicked alert's, or to ask for one. A proposal is about one
  // plan, named by its goal (DECISIONS D33), and changes nothing until it is
  // approved: the dialog shows, day by day, the blocks it takes away and the
  // ones it adds, its flags in words, then 승인 or 거절 (with an optional reason
  // of the person's own, stored and never shown again). A request asks which
  // plan when more than one is in force. Refusals are the backend's words; a
  // held-back request says when it may be made again, and changed hours, an
  // expired proposal or broken rules offer a new proposal from the day as it is.
  let { proposal: initial, plan, request = null, zone, date, plans, names, reload, onchange, onclose, ondone }: {
    // The proposal it opens on (any state); null asks for a new one.
    proposal: PlannerReplanProposal | null;
    // The plan a request starts on; the first one in force otherwise.
    plan?: string;
    // Without a proposal: ask for one of `plan` at once, of these tasks (a
    // button outside already said 다시 맞추기, DECISIONS D47).
    request?: { reason?: PlannerReplanReason; affected?: string[] } | null;
    // The zone and the date of the day the pane shows: times and days are read in it.
    zone: string;
    date: string;
    // The plans in force (what a request may name) and how the screen names each plan.
    plans: PlannerTodayPlan[];
    names: Record<string, string>;
    // Reads the day again (a plan that left).
    reload: () => Promise<void>;
    // A proposal was made or found changed: the pane's pending lines read again.
    onchange: () => void;
    // Closed without approving or rejecting.
    onclose: () => void;
    // Approved or rejected, and what to say about it.
    ondone: (message: string) => void;
  } = $props();

  const DAY = 86_400_000;
  const HOURS = '그사이 가용 시간이나 약속이 바뀌어 이 제안은 승인할 수 없습니다. 지금 상태로 다시 계산해 주세요.';
  const CHANGED = '그사이 다른 곳에서 제안이 바뀌어 다시 불러왔습니다. 확인한 뒤 다시 시도해 주세요.';
  const GONE = '이 제안을 찾을 수 없습니다. 이미 지워졌을 수 있습니다.';

  let dialog: HTMLDialogElement;
  let heading = $state<HTMLElement | null>(null);
  let firstField = $state<HTMLElement | null>(null);
  let stage = $state<'ask' | 'review' | 'reject'>('ask');
  let proposal = $state<PlannerReplanProposal | null>(null);
  let chosen = $state('');
  let busy = $state(false);
  let closing = false;
  let error = $state('');
  // When a held-back request may be made again.
  let retryAt = $state<string | null>(null);
  let violations = $state<PlannerViolation[]>([]);
  // A refused approval offers a proposal computed from the day as it is now.
  let recompute = $state(false);
  // The proposal is no longer there.
  let gone = $state(false);
  let note = $state('');
  // The moment a rejection would hold its reason back until, set when the rejection is asked.
  let holdUntil = $state('');

  let pending = $derived(proposal?.state === 'pending' && !gone);
  let planText = $derived(proposal ? names[proposal.plan_id] ?? '계획' : '');
  let inForce = $derived(proposal !== null && plans.some((item) => item.id === proposal?.plan_id));
  // An expired proposal can be asked for again; an approved, rejected or superseded one cannot.
  let again = $derived(inForce && !gone && (recompute || proposal?.state === 'expired'));
  let diff = $derived(proposal?.before ? replanDiff(proposal.before.blocks, proposal.candidate.blocks) : null);
  // Without the snapshot only the proposed blocks show, as blocks it adds.
  let days = $derived(proposal ? replanDays(diff ? diff.changes : proposal.candidate.blocks.map((block) => ({ kind: 'added' as const, task_id: block.task_id, after: block })), zone) : []);
  let removed = $derived(days.reduce((sum, day) => sum + day.removed.length, 0));
  let added = $derived(days.reduce((sum, day) => sum + day.added.length, 0));
  // The tightest due's slack before and after, when a due counts.
  let slack = $derived(proposal?.before?.metrics.task_slack.length ? [proposal.before.metrics.min_slack_min, proposal.candidate.metrics.min_slack_min] : null);
  let titles = $derived(new Map(proposal ? [...(proposal.before?.blocks ?? []), ...proposal.candidate.blocks].flatMap((block) => block.title === null ? [] : [[block.task_id, block.title] as const]) : []));
  // Titles of the open tasks, read when a refusal names a task the proposal
  // does not (another plan's block over an appointment refuses it too).
  let others = $state(new Map<string, string>());
  let words = $derived<PlanWords>({ zone, format: clock.format, title: (id) => titles.get(id) ?? others.get(id) });

  onMount(() => {
    proposal = initial;
    stage = initial ? 'review' : 'ask';
    chosen = plans.some((item) => item.id === plan) ? plan! : plans[0]?.id ?? '';
    dialog.showModal();
    void tick().then(() => (stage === 'ask' ? firstField : heading)?.focus());
    if (!initial && request && chosen) void ask(chosen, request.reason, request.affected);
  });

  // A plan that left while asking: the choice moves to one still in force.
  $effect(() => {
    if (stage === 'ask' && !plans.some((item) => item.id === chosen)) chosen = plans[0]?.id ?? '';
  });

  function reset() {
    error = '';
    retryAt = null;
    violations = [];
    recompute = false;
  }

  function dayWords(day: string): string {
    if (day === date) return '오늘';
    return day === addDays(date, 1) ? '내일' : dayLabel(day);
  }

  function time(block: ReplanSpan): string {
    return `${blockTime(block.start_at, block.end_at, zone, clock.format).time} · ${durationLabel(Math.round((Date.parse(block.end_at) - Date.parse(block.start_at)) / 60_000))}`;
  }

  function holdText(reason: PlannerReplanReason): string {
    const until = instantLabel(holdUntil, zone, clock.format);
    return reason === 'user_request'
      ? `거절하면 ${until}까지 이 계획의 다시 맞추기를 직접 요청할 수 없습니다.`
      : `거절하면 이 계획에서 ‘${reasonLabels[reason]}’ 때문인 제안은 ${until}까지 다시 만들지 않습니다. 그동안에도 다시 맞추기를 직접 요청할 수는 있습니다.`;
  }

  // Asks for a proposal of a plan; `reason` computes again what a refused proposal was about, `affected` names the tasks it may move.
  async function ask(planId: string, reason?: PlannerReplanReason, affected?: string[]) {
    if (busy || !planId) return;
    busy = true;
    reset();
    try {
      const made = await invoke<PlannerReplanProposal>('planner_request_replan_proposal', {
        request: { plan_id: planId, ...(reason ? { reason } : {}), ...(affected?.length ? { affected_task_ids: affected } : {}) },
      });
      if (closing) return;
      proposal = made;
      gone = false;
      stage = 'review';
      onchange();
      await tick();
      heading?.focus();
    } catch (failure) {
      const code = plannerErrorCode(failure);
      error = plannerError(failure);
      if (code === 'replan_suppressed') retryAt = retryInstant((failure as PlannerError).retry_after_sec, Date.now());
      // The plan is gone or no longer has an approved schedule: the day says what is in force.
      if (code === 'not_found' || code === 'proposal_state_conflict') await reload();
    } finally {
      busy = false;
    }
  }

  async function reread(id: string) {
    try {
      const fresh = await invoke<PlannerReplanProposal>('planner_get_replan_proposal', { id });
      if (!closing) proposal = fresh;
    } catch (failure) {
      if (plannerErrorCode(failure) === 'not_found') gone = true;
    }
    onchange();
  }

  async function approve() {
    const open = proposal;
    if (!open || busy || !pending) return;
    busy = true;
    reset();
    try {
      await invoke<PlannerPlanVersion>('planner_approve_replan_proposal', { id: open.id, availabilityVersion: open.availability_version });
      finish(`${names[open.plan_id] ?? '계획'}을 다시 맞췄습니다.`);
    } catch (failure) {
      const code = plannerErrorCode(failure);
      error = code === 'availability_changed' ? HOURS : plannerError(failure);
      // A failure outside the planner leaves the proposal as it was: approving again may work.
      if (code === null || code === 'internal_error') return;
      violations = code === 'constraint_violation' ? (failure as PlannerError).violations ?? [] : [];
      if (violations.some((violation) => violation.task_id && !titles.has(violation.task_id))) {
        // Without the titles the refusal still reads, as "어떤 할 일".
        others = new Map((await invoke<PlannerTask[]>('planner_list_open_tasks').catch(() => [])).map((task) => [task.id, task.title]));
      }
      recompute = code === 'availability_changed' || code === 'constraint_violation' || code === 'proposal_state_conflict';
      if (code === 'proposal_state_conflict' || code === 'not_found') await reread(open.id);
    } finally {
      busy = false;
    }
  }

  async function toReject() {
    if (busy || !pending) return;
    reset();
    holdUntil = new Date(Date.now() + DAY).toISOString();
    stage = 'reject';
    await tick();
    heading?.focus();
  }

  async function back() {
    if (busy) return;
    reset();
    stage = 'review';
    await tick();
    heading?.focus();
  }

  async function reject(event: SubmitEvent) {
    event.preventDefault();
    const open = proposal;
    if (!open || busy) return;
    busy = true;
    reset();
    const reason = note.trim();
    let returned = false;
    try {
      await invoke<PlannerReplanProposal>('planner_reject_replan_proposal', { id: open.id, expectedVersion: open.version, ...(reason ? { reason } : {}) });
      finish('제안을 거절했습니다. 지금 일정은 그대로입니다.');
    } catch (failure) {
      const code = plannerErrorCode(failure);
      error = code === 'version_conflict' ? CHANGED : plannerError(failure);
      // The reason's own refusal, a failure outside the planner or the planner turned off keep the rejection open.
      if (code === null || code === 'internal_error' || code === 'validation_failed' || code === 'forbidden') return;
      await reread(open.id);
      stage = 'review';
      returned = true;
    } finally {
      busy = false;
    }
    if (returned && !closing) {
      await tick();
      heading?.focus();
    }
  }

  function finish(message: string) {
    closing = true;
    if (dialog.open) dialog.close();
    ondone(message);
  }

  function close() {
    if (closing) return;
    closing = true;
    if (dialog.open) dialog.close();
    onclose();
  }
</script>

<!-- Escape closes it like 닫기 (a pending proposal stays pending) and never reaches the reader behind. -->
<dialog bind:this={dialog} class="replan-dialog sheet" aria-labelledby="replan-dialog-title" aria-busy={busy}
  oncancel={(event) => { event.preventDefault(); if (!busy) close(); }}
  onclose={() => close()}
  onkeydown={(event) => { if (event.key === 'Escape') event.stopPropagation(); }}>
  <header class="replan-head sheet-head">
    <h2 id="replan-dialog-title">{stage === 'ask' ? '다시 맞추기 요청' : '다시 맞추기 제안'}</h2>
    <SheetClose onclick={() => close()} disabled={busy} />
  </header>

  {#snippet messages()}
    {#if error}
      <div class="replan-error" role="alert">
        <p>{error}</p>
        {#if retryAt}<p>{instantLabel(retryAt, zone, clock.format)}부터 다시 요청할 수 있습니다.</p>{/if}
      </div>
    {/if}
    {#if violations.length}
      <ul class="replan-violations" aria-label="맞지 않는 조건" transition:slide>
        {#each violations as violation, index (index)}<li>{violationText(violation, words)}</li>{/each}
      </ul>
    {/if}
  {/snippet}

  {#if stage === 'ask'}
    <form class="replan-stage" onsubmit={(event) => { event.preventDefault(); void ask(chosen); }} novalidate>
      <div class="replan-body sheet-body">
        {#if plans.length > 1}
          <fieldset class="replan-group">
            <legend class="field-label">다시 맞출 계획</legend>
            {#each plans as item (item.id)}
              <label class="replan-check">
                {#if item.id === chosen}
                  <input bind:this={firstField} type="radio" name="replan-plan" value={item.id} bind:group={chosen} />
                {:else}
                  <input type="radio" name="replan-plan" value={item.id} bind:group={chosen} />
                {/if}
                <span>{names[item.id] ?? '계획'}</span>
              </label>
            {/each}
          </fieldset>
        {:else if plans.length}
          <p class="replan-plan"><strong>{names[plans[0].id] ?? '계획'}</strong></p>
        {:else}
          <p class="replan-blocked">승인한 일정이 있는 계획이 없어 다시 맞출 수 없습니다.</p>
        {/if}
        <p class="replan-note">지금부터의 잠기지 않은 블록을 가용 시간과 약속에 맞춰 다시 짠 일정을 제안합니다. 잠근 블록과 지난 블록은 그대로이고, 승인하기 전에는 아무것도 바뀌지 않습니다.</p>
        {@render messages()}
      </div>
      <div class="replan-foot sheet-foot">
        <button type="button" class="button secondary small sheet-dismiss" disabled={busy} onclick={() => close()}>닫기</button>
        {#if plans.length > 1}
          <button class="button small">제안 만들기</button>
        {:else if plans.length}
          <button bind:this={firstField} class="button small">제안 만들기</button>
        {/if}
      </div>
    </form>
  {:else if stage === 'reject' && proposal}
    <form class="replan-stage" onsubmit={reject} novalidate>
      <div class="replan-body sheet-body">
        <h3 class="replan-title" bind:this={heading} tabindex="-1">이 제안을 거절할까요?</h3>
        <p class="replan-note">{holdText(proposal.trigger.reason)}</p>
        <label class="replan-field">
          <span class="field-label">거절 이유 (선택)</span>
          <textarea bind:value={note} maxlength="500" rows="3" readonly={busy}></textarea>
        </label>
        <p class="replan-note">적은 이유는 저장만 하고 화면에 다시 보이지 않습니다.</p>
        {@render messages()}
      </div>
      <div class="replan-foot sheet-foot">
        <button type="button" class="button secondary small" disabled={busy} onclick={() => void back()}>돌아가기</button>
        <button class="button small">거절하기</button>
      </div>
    </form>
  {:else if proposal}
    {@const kind = proposal.trigger.kind}
    <div class="replan-stage">
      <div class="replan-body sheet-body">
        <h3 class="replan-title" bind:this={heading} tabindex="-1">{planText}</h3>
        <p class="replan-why"><span class="replan-kind">{triggerLabels[kind]}</span>{' '}{triggerTexts[kind]}</p>
        {#if !pending}
          <p class="replan-state">{gone ? GONE : stateTexts[proposal.state as Exclude<typeof proposal.state, 'pending'>]}</p>
        {:else}
          <p class="replan-note">{instantLabel(proposal.expires_at, zone, clock.format)}까지 승인할 수 있습니다. 승인하기 전에는 아무것도 바뀌지 않습니다.</p>
          {#if proposal.candidate.flags.length}
            <ul class="replan-flags" aria-label="알아 둘 점">
              {#each proposal.candidate.flags as flag (flag)}<li><Icon name="info" size={13} />{flagTexts[flag]}</li>{/each}
            </ul>
          {/if}
          {#if !proposal.before}
            <p class="replan-note">이 제안은 비교할 정보 없이 저장되어 지금 일정과 견줄 수 없습니다. 제안한 블록만 보입니다.</p>
          {/if}
          {#if days.length}
            <p class="replan-summary">{diff ? `빠지는 블록 ${removed}개 · 생기는 블록 ${added}개` : `제안한 블록 ${added}개`}{#if slack}{' · '}마감 여유 {slackText(slack[0])} → {slackText(slack[1])}{/if}</p>
            {#each days as day (day.date)}
              <section class="replan-day" aria-labelledby={`replan-day-${day.date}`}>
                <h4 id={`replan-day-${day.date}`}>{dayWords(day.date)}</h4>
                <ul>
                  {#each day.removed as block, index (index)}
                    <li class="replan-out"><span class="replan-tag">빠짐</span>{' '}<span class="replan-time">{time(block)}</span>{' '}<span class="replan-task">{block.title ?? '삭제된 할 일'}</span></li>
                  {/each}
                  {#each day.added as block, index (index)}
                    <li class="replan-in"><span class="replan-tag">{diff ? '생김' : '제안'}</span>{' '}<span class="replan-time">{time(block)}</span>{' '}<span class="replan-task">{block.title ?? '삭제된 할 일'}</span></li>
                  {/each}
                </ul>
              </section>
            {/each}
          {:else}
            <p class="replan-note">바뀌는 블록이 없습니다. 지금 일정 그대로입니다.</p>
          {/if}
          {#if diff && (diff.unchanged || diff.locked.length)}
            <p class="replan-note">{[diff.unchanged ? `그 밖의 블록 ${diff.unchanged}개` : '', diff.locked.length ? `잠근 블록 ${diff.locked.length}개` : ''].filter(Boolean).join('와 ')}는 그대로입니다.</p>
          {/if}
        {/if}
        {@render messages()}
      </div>
      <div class="replan-foot sheet-foot">
        <button type="button" class="button secondary small sheet-dismiss" disabled={busy} onclick={() => close()}>닫기</button>
        <div class="replan-foot-end">
          {#if again}<button type="button" class="button secondary small" onclick={() => proposal && void ask(proposal.plan_id, proposal.trigger.reason)}>지금 상태로 다시 계산</button>{/if}
          {#if pending}
            <button type="button" class="button secondary small" onclick={() => void toReject()}>거절</button>
            <button type="button" class="button small" onclick={() => void approve()}>승인</button>
          {/if}
        </div>
      </div>
    </div>
  {/if}
</dialog>

<style>
  .replan-dialog { width: min(520px, calc(100vw - 32px)); max-width: none; max-height: calc(100vh - 48px); margin: auto; padding: 0; border: 1px solid var(--line-strong); border-radius: 10px; background: var(--surface); color: var(--text); box-shadow: 0 10px 32px rgb(0 0 0 / .14), 0 1px 3px rgb(0 0 0 / .08); }
  :global(:root[data-theme=dark]) .replan-dialog { box-shadow: 0 10px 32px rgb(0 0 0 / .45), 0 1px 3px rgb(0 0 0 / .3); }
  .replan-dialog[open] { display: flex; flex-direction: column; }
  .replan-dialog::backdrop { background: rgb(0 0 0 / .28); }
  .replan-head { padding: 18px 22px 14px; border-bottom: 1px solid var(--line); }
  .replan-head h2 { font-size: 17px; font-weight: 700; }
  /* An auto basis, as in PlanFlow and TodayProposal: a 0% one collapses the auto-height dialog in WebKitGTK. */
  .replan-stage { display: flex; flex-direction: column; min-height: 0; flex: 1 1 auto; }
  .replan-body { display: grid; gap: 12px; align-content: start; min-height: 0; overflow-y: auto; padding: 16px 22px; font-size: 13px; }
  .replan-title { font-size: 15px; font-weight: 650; word-break: keep-all; }
  .replan-title:focus { outline: none; }
  .replan-why { line-height: 1.6; word-break: keep-all; }
  .replan-kind { display: inline-block; margin-right: 4px; padding: 0 6px; border-radius: 4px; background: var(--soft); color: var(--accent); font-size: 12px; font-weight: 600; }
  .replan-state { color: var(--secondary); line-height: 1.6; word-break: keep-all; }
  .replan-note { font-size: 12.5px; color: var(--secondary); line-height: 1.6; word-break: keep-all; }
  .replan-blocked { font-size: 12.5px; color: var(--danger); line-height: 1.6; word-break: keep-all; }
  .replan-flags { display: grid; gap: 2px; margin: 0; padding: 0; list-style: none; font-size: 12.5px; line-height: 1.55; }
  .replan-flags li { display: flex; align-items: flex-start; gap: 5px; word-break: keep-all; }
  .replan-flags :global(svg) { flex: none; margin-top: 3px; color: var(--accent); }
  .replan-summary { font-size: 12.5px; font-weight: 600; font-variant-numeric: tabular-nums; }
  .replan-day { display: grid; gap: 4px; }
  .replan-day h4 { font-size: 12.5px; font-weight: 600; color: var(--secondary); }
  .replan-day ul { display: grid; gap: 4px; margin: 0; padding: 0; list-style: none; }
  .replan-day li { display: flex; flex-wrap: wrap; align-items: baseline; gap: 2px 8px; padding: 6px 10px; border: 1px solid var(--line); border-radius: 8px; background: var(--pane); font-variant-numeric: tabular-nums; }
  .replan-tag { flex: none; min-width: 30px; font-size: 12px; font-weight: 600; }
  .replan-out .replan-tag { color: var(--danger); }
  .replan-in .replan-tag { color: var(--accent); }
  .replan-time { font-size: 12.5px; color: var(--secondary); }
  .replan-task { min-width: 0; overflow-wrap: anywhere; }
  .replan-out .replan-time, .replan-out .replan-task { text-decoration: line-through; text-decoration-color: var(--muted); color: var(--muted); }
  .replan-plan { font-size: 14px; }
  .replan-group { display: grid; gap: 6px; margin: 0; padding: 0; border: 0; }
  .replan-group legend { margin: 0 0 2px; color: var(--secondary); }
  .replan-check { display: flex; align-items: center; gap: 6px; }
  .replan-field { display: grid; gap: 4px; }
  .replan-field .field-label { margin: 0; color: var(--secondary); }
  .replan-field textarea { min-height: 72px; padding: 8px 10px; font: inherit; font-size: 13px; line-height: 1.6; }
  .replan-error { display: grid; gap: 2px; font-size: 12.5px; color: var(--danger); line-height: 1.6; word-break: keep-all; }
  .replan-violations { display: grid; gap: 2px; margin-top: -6px; padding-left: 16px; list-style: disc; font-size: 12.5px; color: var(--danger); line-height: 1.55; }
  .replan-foot { display: flex; justify-content: space-between; gap: 8px; padding: 12px 22px; border-top: 1px solid var(--line); }
  .replan-foot-end { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 8px; }
  @media (max-width: 640px) {
    .replan-head, .replan-body, .replan-foot { padding-left: 16px; padding-right: 16px; }
  }
  /* The phone (app.css .sheet): a full-screen sheet with the × on top; the type two steps up, the
     rows of before and after and the plan choices a thumb's height, the actions sharing the bottom. */
  :global(:root[data-form=phone]) .replan-title { font-size: 17px; }
  :global(:root[data-form=phone]) .replan-plan { font-size: 16px; }
  :global(:root[data-form=phone]) .replan-kind { font-size: 14px; }
  :global(:root[data-form=phone]) .replan-note { font-size: 14px; }
  :global(:root[data-form=phone]) .replan-blocked { font-size: 14px; }
  :global(:root[data-form=phone]) .replan-flags { font-size: 14px; }
  :global(:root[data-form=phone]) .replan-summary { font-size: 14px; }
  :global(:root[data-form=phone]) .replan-error { font-size: 14px; }
  :global(:root[data-form=phone]) .replan-violations { font-size: 14px; }
  :global(:root[data-form=phone]) .replan-day h4 { font-size: 14px; }
  :global(:root[data-form=phone]) .replan-day li { min-height: 44px; align-content: center; padding: 8px 12px; }
  :global(:root[data-form=phone]) .replan-tag { font-size: 14px; }
  :global(:root[data-form=phone]) .replan-time { font-size: 14px; }
  :global(:root[data-form=phone]) .replan-check { min-height: 44px; gap: 10px; }
  :global(:root[data-form=phone]) .replan-field textarea { font-size: 16px; }</style>
