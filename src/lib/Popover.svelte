<script lang="ts">
  import type { Snippet } from 'svelte';
  import Icon from './Icon.svelte';

  // A light-dismiss popover anchored to the button whose `popovertarget` is `id`.
  // The browser handles Escape, outside clicks and returning focus to that button.
  // `sheet` (the phone, PHASE6-PLAN §2.1): a sheet from the bottom of the screen with its own 닫기
  // instead (app.css, .sheet-popover). Anchored to nothing, it stays while the page scrolls or the
  // window resizes, which the keyboard rising on Android does.
  let { id, label, wide = false, sheet = false, onclose, children }: { id: string; label: string; wide?: boolean; sheet?: boolean; onclose?: () => void; children: Snippet } = $props();
  let panel: HTMLDivElement;

  function anchor() {
    return document.querySelector<HTMLElement>(`[popovertarget="${id}"]`);
  }

  function place() {
    const target = anchor();
    if (!target) return;
    const gutter = 16;
    const box = target.getBoundingClientRect();
    const width = Math.min(wide ? 360 : 300, window.innerWidth - gutter * 2);
    const left = Math.max(gutter, Math.min(box.left + box.width / 2 - width / 2, window.innerWidth - width - gutter));
    panel.style.width = `${width}px`;
    panel.style.left = `${left}px`;
    panel.style.top = `${box.bottom + 6}px`;
    const height = panel.offsetHeight;
    if (height && box.bottom + 6 + height > window.innerHeight - gutter && box.top - 6 - height >= gutter) {
      panel.style.top = `${box.top - 6 - height}px`;
    }
  }

  function close() {
    if (panel?.matches(':popover-open')) panel.hidePopover();
  }

  function toggled(event: ToggleEvent) {
    if (event.newState === 'open') {
      if (!sheet) {
        place();
        // A fixed panel would drift from its anchor when the page scrolls.
        window.addEventListener('scroll', close, { passive: true, once: true });
        window.addEventListener('resize', close, { once: true });
      }
      panel.querySelector<HTMLElement>('[data-autofocus]')?.focus();
    } else {
      window.removeEventListener('scroll', close);
      window.removeEventListener('resize', close);
      onclose?.();
    }
  }

  $effect(() => close);
</script>

<div {id} bind:this={panel} popover="auto" class="popover" class:wide class:sheet-popover={sheet} role="dialog" aria-label={label} ontoggle={toggled}>
  {#if sheet}<button type="button" class="sheet-popover-close" popovertarget={id} popovertargetaction="hide" aria-label="닫기"><Icon name="close" size={22} /></button>{/if}
  {@render children()}
</div>
