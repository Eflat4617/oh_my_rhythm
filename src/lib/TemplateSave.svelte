<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import type { PlannerTemplate, PlannerTemplateSave } from './types';
  import { plannerError } from './planner';
  import { isAndroid } from './platform';
  import Popover from './Popover.svelte';
  import SheetClose from './SheetClose.svelte';

  // 틀로 저장 (DECISIONS D30), on a goal of the 할 일 page: the goal's tasks as
  // they are now (titles, order, what waits for what, splitting and each base
  // 예상 시간) become a template under a name the person gives, the goal's
  // title at first. The next 계획 세우기 with a title like the name offers it,
  // and confirming it drafts these steps; 내 패턴 lists the templates to rename
  // or delete. A goal whose tasks a plan could not be approved from is refused
  // in words inside the popover, and nothing is saved.
  let { goal, disabled = false, onsaved }: {
    goal: { id: string; title: string };
    disabled?: boolean;
    onsaved: (template: PlannerTemplate) => void;
  } = $props();

  let id = $derived(`planner-template-save-${goal.id}`);
  // On the phone a full-screen sheet (PHASE6-PLAN §2.1) in place of the popover, whose field the
  // keyboard would close as it resizes the window; the desktop keeps the popover.
  const phone = isAndroid;
  let trigger = $state<HTMLButtonElement>();
  let sheet = $state<HTMLDialogElement>();
  let open = $state(false);
  let name = $state('');
  let busy = $state(false);
  let error = $state('');

  function start() {
    name = goal.title;
    error = '';
    open = true;
  }

  function close() {
    if (!phone) document.getElementById(id)?.hidePopover();
    else if (open) {
      open = false;
      // Out of the modal state first: the page behind is inert until then.
      sheet?.close();
      trigger?.focus();
    }
  }

  // The sheet opens modal with the name ready to change; Escape and the back button cancel it.
  function showSheet(node: HTMLDialogElement) {
    node.showModal();
    node.querySelector('input')?.select();
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (busy) return;
    busy = true;
    error = '';
    try {
      const request: PlannerTemplateSave = { goal_id: goal.id, name };
      const template = await invoke<PlannerTemplate>('planner_save_template', { template: request });
      close();
      onsaved(template);
    } catch (reason) {
      error = plannerError(reason);
    } finally {
      busy = false;
    }
  }
</script>

{#if phone}
  <button class="text-button template-trigger" bind:this={trigger} {disabled} aria-label={`${goal.title} 틀로 저장`} aria-haspopup="dialog" onclick={start}>틀로 저장</button>
  {#if open}
    <dialog bind:this={sheet} class="template-sheet sheet" aria-label={`${goal.title} 틀로 저장`} {@attach showSheet}
      oncancel={(event) => { event.preventDefault(); close(); }} onclose={close}>
      <form class="template-sheet-form" onsubmit={save}>
        <header class="template-sheet-head sheet-head"><h2>틀로 저장</h2><SheetClose onclick={close} /></header>
        <div class="template-sheet-body sheet-body">
          <p class="template-sheet-lede">‘{goal.title}’의 할 일과 순서, 예상 시간을 틀로 남깁니다. 비슷한 제목으로 계획을 세우면 이 틀로 단계를 채울지 묻습니다.</p>
          <label class="template-sheet-field"><span class="field-label">틀 이름</span><input bind:value={name} maxlength="200" aria-invalid={error ? 'true' : undefined} /></label>
          {#if error}<p class="archive-error" role="alert">{error}</p>{/if}
        </div>
        <footer class="sheet-foot">
          <button type="button" class="button secondary small sheet-dismiss" onclick={close}>취소</button>
          <button type="submit" class="button small" disabled={busy}>저장</button>
        </footer>
      </form>
    </dialog>
  {/if}
{:else}
<button class="text-button" popovertarget={id} {disabled} aria-label={`${goal.title} 틀로 저장`} onclick={start}>틀로 저장</button>
<Popover {id} label={`${goal.title} 틀로 저장`} wide onclose={() => { open = false; }}>
  {#if open}
    <form class="template-save" onsubmit={save}>
      <p class="popover-title">틀로 저장</p>
      <p class="footnote">이 목표의 할 일과 순서, 예상 시간을 틀로 남깁니다. 비슷한 제목으로 계획을 세우면 이 틀로 단계를 채울지 묻습니다.</p>
      <label class="popover-field">틀 이름<input data-autofocus bind:value={name} maxlength="200" aria-invalid={error ? 'true' : undefined} /></label>
      {#if error}<p class="archive-error" role="alert">{error}</p>{/if}
      <div class="popover-actions">
        <button type="button" class="text-button" onclick={close}>취소</button>
        <button type="submit" class="button small" disabled={busy}>저장</button>
      </div>
    </form>
  {/if}
</Popover>
{/if}

<style>
  .template-save { display: grid; gap: 8px; }
  .template-save .footnote { margin: 0; }
  .template-save .archive-error { margin: 0; }
  /* The phone's sheet (app.css), opened from a thumb-sized 틀로 저장 in the goal's head (Z5 found it 27 px tall). */
  :global(:root[data-form=phone]) .template-trigger { min-height: 44px; padding-inline: 8px; }
  :global(:root[data-form=phone]) .template-sheet-form { display: flex; flex-direction: column; flex: 1 1 auto; min-height: 0; }
  :global(:root[data-form=phone]) .template-sheet-body { display: grid; gap: 14px; align-content: start; min-height: 0; overflow-y: auto; }
  :global(:root[data-form=phone]) .template-sheet-lede { font-size: 14px; line-height: 1.6; color: var(--text-2); word-break: keep-all; overflow-wrap: anywhere; }
  :global(:root[data-form=phone]) .template-sheet-field { display: grid; gap: 6px; }
  :global(:root[data-form=phone]) .template-sheet-field .field-label { margin: 0; color: var(--secondary); }
  :global(:root[data-form=phone]) .template-sheet-field input { width: 100%; min-width: 0; font: inherit; color: var(--text); background: var(--field); border: 1px solid var(--line-strong); border-radius: 6px; padding: 4px 10px; }
  :global(:root[data-form=phone]) .template-sheet-field input[aria-invalid=true] { border-color: var(--danger); }
  :global(:root[data-form=phone]) .template-sheet-body .archive-error { margin: 0; padding: 0; }
</style>
