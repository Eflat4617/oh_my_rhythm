<script lang="ts">
  import { untrack } from 'svelte';
  import type { PlannerBlockConflict } from './types';
  import { blockConflicts, zonedParts } from './planner';
  import { conflictSubject, conflictText } from './replan';
  import ReplanDialog from './ReplanDialog.svelte';

  // 겹친 블록 (DECISIONS D47): after an appointment or a timetable is saved, the
  // plans in force whose blocks ahead now lie over it, each with its 다시 맞추기.
  // Nothing moved: the blocks stay until that plan's proposal is approved, and
  // other plans are not held back by them. 다시 맞추기 asks for a proposal of
  // that plan's tasks over the appointment at once (the person pressed it, U14)
  // and opens it in ReplanDialog; a held-back request says when it may be
  // asked again. An approved one is read again, and its line goes.
  let { commitmentIds, initial, zone, against, onmessage }: {
    // The appointments saved: what is read again.
    commitmentIds: string[];
    // The plans as the save found them.
    initial: PlannerBlockConflict[];
    // The planner's zone: the dialog's times and days.
    zone: string;
    // What the blocks lie over, with its particle: "이 약속과", "시간표의 수업과".
    against: string;
    // What a closed proposal says (approved or rejected).
    onmessage?: (message: string) => void;
  } = $props();

  let conflicts = $state<PlannerBlockConflict[]>(untrack(() => initial));
  let open = $state<{ conflict: PlannerBlockConflict; key: number } | null>(null);
  let opener: HTMLElement | null = null;
  let keys = 0;
  let today = $derived(zonedParts(Date.now(), zone).date);

  function planName(conflict: PlannerBlockConflict): string {
    const subject = conflictSubject(conflict);
    return subject ? `${subject} 계획` : '계획';
  }

  async function reload() {
    conflicts = await blockConflicts(commitmentIds);
  }

  function ask(conflict: PlannerBlockConflict, from: HTMLElement) {
    opener = from;
    open = { conflict, key: ++keys };
  }

  function closed() {
    open = null;
    if (opener?.isConnected) opener.focus();
  }

  async function done(message: string) {
    open = null;
    onmessage?.(message);
    await reload();
  }
</script>

{#if conflicts.length}
  <div class="block-conflicts" role="group" aria-label="겹친 블록">
    <ul>
      {#each conflicts as conflict (conflict.plan_id)}
        <li>
          <span class="block-conflict-text">{conflictText(conflict, against)}</span>
          <button type="button" class="button secondary small" aria-label={`${planName(conflict)} 다시 맞추기`} onclick={(event) => ask(conflict, event.currentTarget)}>다시 맞추기</button>
        </li>
      {/each}
    </ul>
    <p class="footnote block-conflicts-note">겹친 블록은 그대로 두었습니다. 다시 맞추기를 누르면 그 계획의 블록을 다시 짠 제안을 보여 주고, 승인해야 바뀝니다. 다른 계획은 이 블록 때문에 막히지 않습니다.</p>
  </div>
{/if}
{#if open}
  {#key open.key}
    <ReplanDialog proposal={null} plan={open.conflict.plan_id} request={{ affected: open.conflict.task_ids }} {zone} date={today}
      plans={[{ id: open.conflict.plan_id, version: open.conflict.plan_version }]} names={{ [open.conflict.plan_id]: planName(open.conflict) }}
      {reload} onchange={() => {}} onclose={closed} ondone={(message) => void done(message)} />
  {/key}
{/if}

<style>
  .block-conflicts { display: grid; gap: 6px; padding: 10px 12px; border: 1px solid var(--line-strong); border-radius: 8px; background: var(--pane); }
  .block-conflicts ul { display: grid; gap: 6px; margin: 0; padding: 0; list-style: none; }
  .block-conflicts li { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 6px 12px; }
  .block-conflict-text { min-width: 0; font-size: 13px; line-height: 1.55; word-break: keep-all; overflow-wrap: anywhere; }
  .block-conflicts-note { margin: 0; font-size: 12px; line-height: 1.55; word-break: keep-all; }
</style>
