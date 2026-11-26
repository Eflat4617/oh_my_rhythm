<script lang="ts">
  // A password field with 보기/숨기기 (설정 › 기기 동기화's Rhythm 계정, task C34): pasting works as in
  // any field, the text shows only while 보기 is pressed, and the field hides it again once emptied
  // (the pane empties every password field when an answer comes, whatever it was).
  let { id, label, value = $bindable(''), autocomplete, readonly = false, disabled = false, invalid = false, describedby }: {
    id: string;
    /** The field's name, for its button: 비밀번호 보기, 새 비밀번호 확인 숨기기. */
    label: string;
    value?: string;
    autocomplete: 'current-password' | 'new-password';
    readonly?: boolean;
    disabled?: boolean;
    invalid?: boolean;
    describedby?: string;
  } = $props();

  let shown = $state(false);
  let input = $state<HTMLInputElement>();

  $effect(() => {
    if (!value) shown = false;
  });

  export function focus() {
    input?.focus();
  }
</script>

<span class="password-field">
  <input bind:this={input} {id} type={shown ? 'text' : 'password'} bind:value {autocomplete} autocapitalize="off" spellcheck="false"
    {readonly} {disabled} aria-invalid={invalid} aria-describedby={describedby} />
  <button type="button" class="text-button" aria-controls={id} aria-label={`${label} ${shown ? '숨기기' : '보기'}`} {disabled} onclick={() => shown = !shown}>{shown ? '숨기기' : '보기'}</button>
</span>

<style>
  .password-field { display: flex; align-items: center; gap: 4px; width: min(300px, 100%); flex-shrink: 1; min-width: 0; }
  .password-field input { flex: 1; min-width: 0; }
  .password-field .text-button { flex-shrink: 0; }
  @media (max-width: 640px) {
    .password-field { flex: 1 1 100%; width: auto; }
  }
  :global(:root[data-form=phone]) .password-field input { min-height: 44px; font-size: 16px; }
</style>
