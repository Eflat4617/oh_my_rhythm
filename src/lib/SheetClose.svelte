<script lang="ts">
  import Icon from './Icon.svelte';
  import { isAndroid } from './platform';

  // The × in a full-screen sheet's title row (PHASE6-PLAN §2.1): on the phone a dialog closes from its
  // top (app.css, .sheet), so this renders only there and runs the same close as the footer's 닫기 or
  // 취소, which the phone hides (.sheet-dismiss). The desktop keeps its footer and gets nothing here.
  // `button` binds the × for a dialog that moves the focus to it (null on the desktop).
  let { onclick, disabled = false, label = '닫기', button = $bindable(null) }: { onclick: () => void; disabled?: boolean; label?: string; button?: HTMLButtonElement | null } = $props();
</script>

{#if isAndroid}<button bind:this={button} type="button" class="sheet-close" aria-label={label} {disabled} {onclick}><Icon name="close" size={22} /></button>{/if}
