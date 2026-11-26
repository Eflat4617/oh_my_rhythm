<script lang="ts">
  import { tick, untrack } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { PlannerGoal, PlannerGoalPage, PlannerPlan, PlannerReplanProposal, PlannerReplanProposalPage, PlannerTask, PlannerToday } from './types';
  import { plannerError, plannerErrorCode } from './planner';
  import { planName, triggerLabels } from './replan';
  import Icon from './Icon.svelte';
  import ReplanDialog from './ReplanDialog.svelte';
  import { slide } from './motion';

  // 다시 맞추기 on 오늘 (PHASE3-PLAN §2.7, C16): above the day's blocks, a line for
  // each pending proposal saying why it was made and which plan it is about
  // (DECISIONS D33), which opens it in ReplanDialog. `ask` opens the dialog to
  // request one (the heading of 오늘의 블록 calls it), and a clicked 다시 맞추기
  // alert opens its proposal. The pending proposals are read again each time the
  // pane reads the day. `needed` (task Z4): the plans device sync's merge took
  // blocks ahead from, because another device's blocks held the same time
  // (sync_repair's 다시 맞추기 필요); each in force gets a line whose 다시 맞추기
  // asks for a proposal of that plan, and goes once one is approved or rejected.
  let { desktop, today, point = null, onpointed, reload, ondone, needed = [], onhandled }: {
    desktop: boolean;
    // The day as the pane last read it.
    today: PlannerToday | null;
    // A clicked alert's proposal, opened once (a new token each click).
    point?: { id: string; token: number } | null;
    onpointed?: () => void;
    // Reads the day again.
    reload: () => Promise<void>;
    // A proposal was approved or rejected (or an alert's is gone): what the pane says.
    ondone: (message: string) => void;
    // Plans device sync's merge took blocks ahead from, and what clears one (null: all).
    needed?: string[];
    onhandled?: (id: string | null) => void;
  } = $props();

  const UNSEEN = '알림을 보낸 다시 맞추기 제안을 찾을 수 없습니다. 이미 지워졌을 수 있습니다.';

  let pending = $state<PlannerReplanProposal[]>([]);
  // How the screen names each plan, by id (a plan's scope never changes).
  let names = $state<Record<string, string>>({});
  // The open dialog: the proposal it shows, or none to ask for one (of `plan` first when set).
  let open = $state<{ proposal: PlannerReplanProposal | null; key: number; plan?: string } | null>(null);
  // The plans the merge took blocks from that are still in force.
  let shownNeeded = $derived(needed.filter((id) => today?.plans.some((plan) => plan.id === id)));
  let keys = 0;
  let opener: HTMLElement | null = null;
  let pointing = 0;
  let reading = 0;
  let goals: PlannerGoal[] = [];
  const naming = new Set<string>();

  // Each read of the day reads the pending proposals again.
  $effect(() => {
    const day = today;
    if (desktop && day) untrack(() => void refresh());
  });

  // A clicked alert: its proposal opens, whatever state it is in by now.
  $effect(() => {
    const request = point;
    if (!request || !desktop || request.token === pointing) return;
    pointing = request.token;
    untrack(() => void pointAt(request.id));
  });

  async function refresh() {
    const current = ++reading;
    try {
      const page = await invoke<PlannerReplanProposalPage>('planner_list_replan_proposals', { query: { state: 'pending', limit: 100 } });
      if (current !== reading) return;
      pending = page.items;
    } catch {
      // The lines stay as they were; the next read of the day tries again.
    }
    void name([...(today?.plans ?? []).map((plan) => plan.id), ...pending.map((proposal) => proposal.plan_id), ...needed]);
  }

  async function readGoals(): Promise<PlannerGoal[]> {
    const all: PlannerGoal[] = [];
    let cursor: string | null = null;
    do {
      const page: PlannerGoalPage = await invoke<PlannerGoalPage>('planner_list_goals', { query: { limit: 100, ...(cursor ? { cursor } : {}) } });
      all.push(...page.items);
      cursor = page.next_cursor;
    } while (cursor);
    return all;
  }

  // Names the plans not named yet: by their goal's title, or by their tasks'.
  async function name(ids: string[]) {
    const wanted = [...new Set(ids)].filter((id) => !(id in names) && !naming.has(id));
    if (!wanted.length) return;
    for (const id of wanted) naming.add(id);
    try {
      const plans = (await Promise.all(wanted.map((id) => invoke<PlannerPlan>('planner_get_plan', { id }).catch(() => null))))
        .filter((plan): plan is PlannerPlan => plan !== null);
      if (plans.some((plan) => 'goal_id' in plan.scope && !goals.some((goal) => 'goal_id' in plan.scope && goal.id === plan.scope.goal_id))) {
        goals = await readGoals().catch(() => goals);
      }
      const titles = new Map<string, string>();
      if (plans.some((plan) => 'task_ids' in plan.scope)) {
        const tasks = await invoke<PlannerTask[]>('planner_list_open_tasks').catch(() => [] as PlannerTask[]);
        for (const task of tasks) titles.set(task.id, task.title);
        for (const block of [...(today?.blocks ?? []), ...pending.flatMap((proposal) => proposal.candidate.blocks)]) {
          if (block.title !== null && !titles.has(block.task_id)) titles.set(block.task_id, block.title);
        }
      }
      const named = { ...names };
      for (const plan of plans) named[plan.id] = planName(plan.scope, goals, (id) => titles.get(id)) ?? '계획';
      names = named;
    } finally {
      for (const id of wanted) naming.delete(id);
    }
  }

  async function pointAt(id: string) {
    onpointed?.();
    try {
      const proposal = await invoke<PlannerReplanProposal>('planner_get_replan_proposal', { id });
      opener = null;
      open = { proposal, key: ++keys };
      void name([proposal.plan_id]);
    } catch (reason) {
      ondone(plannerErrorCode(reason) === 'not_found' ? UNSEEN : plannerError(reason));
    }
  }

  /** Opens the dialog to ask for a proposal of a plan in force (`plan` first when given). */
  export function ask(plan?: string) {
    opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    open = { proposal: null, key: ++keys, plan };
    if (today) void name(today.plans.map((plan) => plan.id));
  }

  function show(proposal: PlannerReplanProposal, from: HTMLElement) {
    opener = from;
    open = { proposal, key: ++keys };
  }

  // Closed without a change: focus goes back to what opened it, else to the pane's heading.
  async function closed() {
    open = null;
    await tick();
    const back = opener?.isConnected ? opener : document.getElementById('today-plan-heading');
    back?.focus();
  }

  function done(message: string) {
    const asked = open?.plan;
    open = null;
    if (asked && needed.includes(asked)) onhandled?.(asked);
    ondone(message);
  }
</script>

{#if shownNeeded.length}
  <div class="replan-needed" role="group" aria-label="기기 동기화로 뺀 블록" transition:slide>
    <ul>
      {#each shownNeeded as id (id)}
        <li>
          <span class="replan-needed-text" id={`replan-needed-${id}`}>다른 기기의 블록과 시간이 겹쳐 {names[id] ?? '한 계획'}의 앞으로의 블록 일부를 뺐습니다.</span>
          <button class="button secondary small" aria-describedby={`replan-needed-${id}`} onclick={() => ask(id)}>다시 맞추기</button>
        </li>
      {/each}
    </ul>
    <p class="footnote replan-needed-note">기기 동기화가 두 기기의 일정을 합치며 먼저 서버에 올라간 쪽의 블록을 남겼습니다. 다시 맞추기를 누르면 이 계획의 블록을 다시 짠 제안을 보여 주고, 승인해야 바뀝니다.<button class="text-button" onclick={() => onhandled?.(null)}>닫기</button></p>
  </div>
{/if}
{#if pending.length}
  <ul class="replan-lines" aria-label="대기 중인 다시 맞추기 제안" transition:slide>
    {#each pending as proposal (proposal.id)}
      <li>
        <button class="replan-line" id={`replan-line-${proposal.id}`} onclick={(event) => show(proposal, event.currentTarget)}>
          <Icon name="refresh" size={13} />
          <span class="replan-line-text"><strong>다시 맞추기 제안</strong>{' · '}{triggerLabels[proposal.trigger.kind]}{' · '}{names[proposal.plan_id] ?? '계획'}</span>
        </button>
      </li>
    {/each}
  </ul>
{/if}
{#if open && today}
  {#key open.key}
    <ReplanDialog proposal={open.proposal} plan={open.plan} zone={today.time_zone} date={today.date} plans={today.plans} {names} {reload}
      onchange={() => void refresh()} onclose={() => void closed()} ondone={done} />
  {/key}
{/if}

<style>
  .replan-needed { display: grid; gap: 6px; padding: 10px 12px; border: 1px solid var(--line-strong); border-radius: 8px; background: var(--pane); }
  .replan-needed ul { display: grid; gap: 6px; margin: 0; padding: 0; list-style: none; }
  .replan-needed li { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 6px 12px; }
  .replan-needed-text { flex: 1 1 14em; min-width: 0; font-size: 12.5px; line-height: 1.55; word-break: keep-all; overflow-wrap: anywhere; }
  .replan-needed-note { margin: 0; font-size: 12px; line-height: 1.55; word-break: keep-all; }
  .replan-lines { display: grid; gap: 2px; margin: 0; padding: 0; list-style: none; }
  .replan-line { display: flex; align-items: flex-start; gap: 6px; width: 100%; padding: 6px 8px; border: 0; border-radius: 6px; background: var(--soft); color: var(--text); font-size: 12px; line-height: 1.5; text-align: left; word-break: keep-all; cursor: pointer; }
  .replan-line:hover { filter: brightness(.98); }
  .replan-line :global(svg) { flex: none; margin-top: 2px; color: var(--accent); }
  .replan-line strong { font-weight: 600; color: var(--accent); }
  /* The phone (PHASE6-PLAN §2.1–2.2): each line and button at least 44 px, the words two steps up. The
     dialog it opens is ReplanDialog's own sheet. */
  :global(:root[data-form=phone]) .replan-line { min-height: 44px; align-items: center; padding: 8px 10px; font-size: 14px; }
  :global(:root[data-form=phone]) .replan-line :global(svg) { margin-top: 0; }
  :global(:root[data-form=phone]) .replan-needed-text { font-size: 14px; }
  :global(:root[data-form=phone]) .replan-needed-note { font-size: 13px; }
  :global(:root[data-form=phone]) .replan-needed :is(.button, .text-button) { min-height: 44px; font-size: 15px; }
</style>
