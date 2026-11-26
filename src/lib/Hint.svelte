<script lang="ts">
  import type { Snippet } from 'svelte';
  import Icon from './Icon.svelte';
  import Popover from './Popover.svelte';
  import { isAndroid } from './platform';

  // A row's explanation, kept out of the layout until asked for. On the phone it opens as a sheet
  // from the bottom headed by the row's name (PHASE6-PLAN §2.1: ⓘ은 아래 시트).
  let { label, children }: { label: string; children: Snippet } = $props();
  const id = $props.id();
</script>

<button type="button" class="hint" popovertarget={id} aria-label={`${label} 설명`}><Icon name="info" size={15} /></button>
<Popover {id} label={`${label} 설명`} sheet={isAndroid}>{#if isAndroid}<p class="popover-title">{label}</p>{/if}{@render children()}</Popover>
