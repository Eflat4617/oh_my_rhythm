<script lang="ts">
  import { clock } from './clock.svelte';
  import Icon from './Icon.svelte';
  import { seatLine, type SeatWatch } from './seat-watch.svelte';

  // 좌석 확인 and the display room's line (DECISIONS D41) in a popover of
  // 오늘의 블록 or on the 집중 page. Nothing is requested until the button is
  // pressed; while a check runs the button stays focusable and waits.
  let { watch, id, variant = 'card' }: {
    watch: SeatWatch;
    // Prefix of the ids the button and the line refer to.
    id: string;
    // In a block's popover the line keeps two lines' room, so a result arriving after it opened does not push it off screen.
    variant?: 'popover' | 'card';
  } = $props();

  let line = $derived(watch.snapshot ? seatLine(watch.snapshot, watch.now, clock.format) : null);
</script>

{#if watch.shown && line}
  <div class="focus-seats" class:in-popover={variant === 'popover'} class:in-card={variant === 'card'} role="group" aria-labelledby={`${id}-label`}>
    <p class="seats-label" id={`${id}-label`}><Icon name="boards" size={13} />열람실 좌석</p>
    <p class="seats-line" id={`${id}-line`} role="status" aria-live="polite">{line.text}{#if line.stale}{' '}<span class="seats-stale">· 이전 조회</span>{/if}</p>
    <button class="button secondary small" aria-disabled={watch.running || undefined} aria-describedby={`${id}-line`} onclick={() => void watch.check()}>좌석 확인</button>
    {#if watch.error}<p class="archive-error seats-error" role="alert">{watch.error}</p>{/if}
  </div>
{/if}

<style>
  .focus-seats { display: grid; grid-template-columns: minmax(0, 1fr) auto; align-items: center; gap: 2px 10px; }
  .focus-seats.in-card { margin-top: 16px; padding-top: 12px; border-top: 1px solid var(--line); }
  .focus-seats.in-popover { margin-top: 10px; padding-top: 8px; border-top: 1px solid var(--line); }
  .seats-label { grid-column: 1 / -1; display: flex; align-items: center; gap: 4px; margin: 0; font-size: 11.5px; font-weight: 600; color: var(--secondary); }
  .seats-label :global(svg) { flex: none; color: var(--accent); }
  .seats-line { margin: 0; min-width: 0; font-size: 12.5px; line-height: 1.55; font-variant-numeric: tabular-nums; overflow-wrap: anywhere; word-break: keep-all; }
  .in-popover .seats-line { min-height: 3.1em; }
  .seats-stale { color: var(--danger); }
  .focus-seats .button[aria-disabled=true] { opacity: 0.55; cursor: default; }
  .seats-error { grid-column: 1 / -1; margin: 4px 0 0; font-size: 12px; }
  @media (max-width: 640px) {
    .focus-seats { grid-template-columns: minmax(0, 1fr); }
    .focus-seats .button { justify-self: start; }
  }
  /* The phone (PHASE6-PLAN §2.2): the line two steps up and 좌석 확인 at least 44 px. */
  :global(:root[data-form=phone]) .focus-seats .seats-line { font-size: 14px; }
  :global(:root[data-form=phone]) .focus-seats .button { min-height: 44px; font-size: 15px; }
</style>
