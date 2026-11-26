<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { DeviceSyncStatus } from './types';
  import { choiceEffects, choiceLabel, choiceReason, choicesFor, deviceSyncError, deviceSyncFailure, differentReason, type DeviceSyncChoice } from './device-sync';
  import SheetClose from './SheetClose.svelte';

  // The choice after a restore here or of the server (고르기 필요), and the
  // way out of 멈춤 (PHASE5-PLAN §2.8, task C26; DECISIONS D53). Each choice is
  // hard to undo, so it shows, as Rhythm's confirmations of a destructive
  // action do, what it changes and what it keeps; its own button runs it. 취소
  // and Escape change nothing: rounds keep waiting (I12). A refusal stays here
  // with its message; a state that moved meanwhile closes the dialog with it,
  // and the opener reads the status again. `checked`: opened from 서버와 같은지
  // 확인 that found this device different while sync is on or paused (task Z4):
  // only 이 기기를 서버에 맞추기.
  let { status, checked = false, onclose }: {
    status: DeviceSyncStatus;
    checked?: boolean;
    // The status after a choice, with the choice and its name; or an error
    // that closed the dialog; or null when nothing was chosen.
    onclose: (outcome: { status?: DeviceSyncStatus; choice?: DeviceSyncChoice; label?: string; error?: string } | null) => void;
  } = $props();

  // The phone shows the dialog as a full-screen sheet (app.css .sheet), 취소 as 닫기 in its title bar
  // (PHASE6-PLAN §2.1).
  // What the dialog shows stays as it was opened.
  const shown = untrack(() => status);
  const fromCheck = untrack(() => checked);
  const choices = (fromCheck ? ['match' as const] : choicesFor(shown)).map((choice) => ({ choice, label: choiceLabel(choice, shown), ...choiceEffects(choice, shown) }));
  const commands: Record<DeviceSyncChoice, string> = { match: 'device_sync_match_server', upload: 'device_sync_upload_restored' };

  let dialog: HTMLDialogElement;
  let heading: HTMLHeadingElement;
  let running = $state<DeviceSyncChoice | null>(null);
  let error = $state('');
  let opener: HTMLElement | null = null;
  let closing = false;

  onMount(() => {
    opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    dialog.showModal();
    void tick().then(() => heading?.focus());
  });

  function close(outcome: Parameters<typeof onclose>[0]) {
    if (closing || (running && outcome === null)) return;
    closing = true;
    dialog.close();
    if (opener?.isConnected) opener.focus();
    onclose(outcome);
  }

  async function choose(choice: DeviceSyncChoice, label: string) {
    if (running) return;
    running = choice;
    error = '';
    try {
      const next = await invoke<DeviceSyncStatus>(commands[choice]);
      running = null;
      close({ status: next, choice, label });
    } catch (reason) {
      running = null;
      // The state moved meanwhile (another window, the loop): the opener reads it again.
      if (deviceSyncFailure(reason)?.code === 'wrong_state') close({ error: deviceSyncError(reason) });
      else error = deviceSyncError(reason);
    }
  }
</script>

<!-- Escape stops here so a page behind does not close with it; without a user activation the
     browser may close the dialog without a cancelable cancel event: it reopens and closes the same way. -->
<dialog bind:this={dialog} class="device-sync-choice sheet" aria-labelledby="device-sync-choice-title" aria-describedby="device-sync-choice-lede" aria-busy={running !== null}
  oncancel={(event) => { event.preventDefault(); close(null); }}
  onclose={() => { if (!closing) { dialog.showModal(); close(null); } }}
  onkeydown={(event) => { if (event.key === 'Escape') event.stopPropagation(); }}>
  <header class="choice-head sheet-head">
    <h2 id="device-sync-choice-title" bind:this={heading} tabindex="-1">기기 동기화 이어 가기</h2>
    <SheetClose disabled={running !== null} onclick={() => close(null)} />
    <p id="device-sync-choice-lede" class="choice-lede">{fromCheck ? differentReason : choiceReason(shown)} 고른 뒤에는 되돌리기 어려우니 무엇이 바뀌고 무엇이 남는지 확인해 주세요.</p>
  </header>
  <div class="choice-body sheet-body">
    {#each choices as option (option.choice)}
      <section class="choice-option" aria-labelledby={`device-sync-choice-${option.choice}`}>
        <h3 id={`device-sync-choice-${option.choice}`}>{option.label}</h3>
        <dl class="choice-facts">
          <dt>바뀌는 것</dt>
          <dd><ul>{#each option.changes as line}<li>{line}</li>{/each}</ul></dd>
          <dt>남는 것</dt>
          <dd><ul>{#each option.keeps as line}<li>{line}</li>{/each}</ul></dd>
        </dl>
        <div class="choice-action">
          <button type="button" class="button small" class:secondary={option.choice === 'upload'} aria-describedby={`device-sync-choice-${option.choice}`} disabled={running !== null}
            onclick={() => void choose(option.choice, option.label)}>{running === option.choice ? (option.choice === 'match' ? '맞추는 중…' : '올리는 중…') : option.label}</button>
        </div>
      </section>
    {/each}
    {#if error}<p class="archive-error choice-note" role="alert">{error}</p>{/if}
  </div>
  <footer class="choice-foot sheet-foot">
    <button type="button" class="button secondary small sheet-dismiss" disabled={running !== null} onclick={() => close(null)}>취소</button>
  </footer>
</dialog>

<style>
  .device-sync-choice { width: min(600px, calc(100vw - 32px)); max-width: none; max-height: calc(100vh - 48px); margin: auto; padding: 0; border: 1px solid var(--line-strong); border-radius: 10px; background: var(--surface); color: var(--text); box-shadow: 0 10px 32px rgb(0 0 0 / .14), 0 1px 3px rgb(0 0 0 / .08); }
  :global(:root[data-theme=dark]) .device-sync-choice { box-shadow: 0 10px 32px rgb(0 0 0 / .45), 0 1px 3px rgb(0 0 0 / .3); }
  /* A column whose children keep their own height (no flex: 1, which WebKitGTK collapses, lane-C Z1); the body scrolls. */
  .device-sync-choice[open] { display: flex; flex-direction: column; }
  .device-sync-choice::backdrop { background: rgb(0 0 0 / .28); }
  .choice-head { display: grid; gap: 6px; padding: 18px 22px 12px; border-bottom: 1px solid var(--line); }
  .choice-head h2 { font-size: 16px; font-weight: 700; }
  .choice-head h2:focus { outline: none; }
  .choice-lede { font-size: 13px; line-height: 1.55; color: var(--text-2); word-break: keep-all; }
  .choice-body { display: grid; gap: 12px; align-content: start; min-height: 0; overflow-y: auto; padding: 14px 22px 16px; font-size: 13px; line-height: 1.55; word-break: keep-all; }
  .choice-option { display: grid; gap: 8px; padding: 12px 14px; border: 1px solid var(--line); border-radius: 8px; }
  .choice-option h3 { margin: 0; font-size: 14px; font-weight: 650; }
  .choice-facts { display: grid; grid-template-columns: 5em minmax(0, 1fr); gap: 6px 12px; margin: 0; }
  .choice-facts dt { font-weight: 650; }
  .choice-facts dd { margin: 0; min-width: 0; color: var(--text-2); }
  .choice-facts ul { display: grid; gap: 3px; margin: 0; padding-left: 18px; list-style: disc; }
  .choice-action { display: flex; justify-content: flex-end; }
  .choice-action .button { max-width: 100%; overflow-wrap: anywhere; }
  .choice-note { margin: 0; font-size: 12px; }
  .choice-foot { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 8px; padding: 12px 22px; border-top: 1px solid var(--line); }
  @media (max-width: 640px) {
    .choice-facts { grid-template-columns: minmax(0, 1fr); gap: 2px; }
    .choice-facts dd { margin-bottom: 6px; }
  }
  /* The phone (app.css .sheet): a full-screen sheet with the × on top in place of 취소, which leaves it no
     footer; each choice keeps its own button, full width at the end of what it changes and keeps. */
  :global(:root[data-form=phone]) .choice-lede { font-size: 14px; }
  :global(:root[data-form=phone]) .choice-option h3 { font-size: 16px; }
  :global(:root[data-form=phone]) .choice-action .button { flex: 1; min-height: 48px; font-size: 16px; }
  :global(:root[data-form=phone]) .choice-note { font-size: 14px; }
</style>
