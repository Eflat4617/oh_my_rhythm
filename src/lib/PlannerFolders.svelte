<script lang="ts">
  import { tick } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { PlannerProject } from './types';
  import { folderName, isStale, plannerError, plannerErrorCode } from './planner';
  import Icon from './Icon.svelte';
  import { slide } from './motion';

  // The 할 일 page's folders (the planner's projects): a row of chips picks the
  // folder whose tasks the page lists (전체 lists them all), and the chosen
  // folder can be renamed, archived or brought back. The Inbox, where a task
  // without a folder goes, is never archived. An archived folder keeps its
  // tasks and is renamed only once it is back; its chip shows while 보관한 폴더
  // 보기 is checked or while it is the chosen one. Each write carries the
  // version last read; a stale one reads the folders again and says so.
  let { folders, counts, total, selected = $bindable(''), showArchived = $bindable(false), disabled = false, onsaved, onreload }: {
    // Every folder, archived ones included, oldest first (the Inbox leads).
    folders: PlannerProject[];
    // Open tasks by folder id, and all open tasks.
    counts: Record<string, number>;
    total: number;
    // The chosen folder's id; '' for 전체.
    selected: string;
    showArchived: boolean;
    // While the page writes or a task form is open: the list must not change under it.
    disabled?: boolean;
    // After a write, what the page's status line says.
    onsaved: (message: string) => void;
    // Reads the folders, and the page, again.
    onreload: () => Promise<void>;
  } = $props();

  const STALE = '그사이 다른 곳에서 폴더가 바뀌어 최신 내용을 다시 불러왔습니다. 확인한 뒤 다시 시도해 주세요.';

  // The inline form: a new folder, or a new name for the chosen one.
  let mode = $state<'new' | 'rename' | null>(null);
  let name = $state('');
  let formError = $state('');
  let error = $state('');
  let busy = $state(false);
  // The button focus returns to when the form closes.
  let returnFocus = 'planner-folder-new';

  let current = $derived(folders.find((folder) => folder.id === selected) ?? null);
  let shown = $derived(folders.filter((folder) => !folder.archived || showArchived || folder.id === selected));
  let archivedCount = $derived(folders.filter((folder) => folder.archived).length);

  async function focus(id: string) {
    await tick();
    document.getElementById(id)?.focus();
  }

  function choose(id: string) {
    selected = id;
    error = '';
    // A new name belongs to the folder it was typed for.
    if (mode === 'rename') {
      mode = null;
      formError = '';
    }
  }

  async function open(next: 'new' | 'rename') {
    mode = next;
    formError = '';
    error = '';
    name = next === 'rename' && current ? folderName(current) : '';
    returnFocus = next === 'new' ? 'planner-folder-new' : 'planner-folder-rename';
    await tick();
    const input = document.getElementById('planner-folder-name') as HTMLInputElement | null;
    input?.focus();
    input?.select();
  }

  async function close() {
    mode = null;
    formError = '';
    await focus(returnFocus);
  }

  // Escape inside the form cancels it.
  function escape(event: KeyboardEvent) {
    if (event.key !== 'Escape' || mode === null) return;
    if (!(event.target instanceof Element) || !event.target.closest('.folder-form')) return;
    event.preventDefault();
    event.stopPropagation();
    void close();
  }

  // One folder write; null when it was refused. A stale version or a folder gone meanwhile reads the folders again.
  async function write(action: () => Promise<PlannerProject>, inForm: boolean): Promise<PlannerProject | null> {
    if (busy) return null;
    busy = true;
    error = '';
    formError = '';
    try {
      return await action();
    } catch (reason) {
      const stale = isStale(reason);
      const message = stale ? STALE : plannerError(reason);
      if (inForm) formError = message;
      else error = message;
      if (stale || plannerErrorCode(reason) === 'not_found') await onreload();
      return null;
    } finally {
      busy = false;
    }
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    const title = name.trim();
    if (!title || busy || !mode) return;
    if (mode === 'new') {
      const made = await write(() => invoke<PlannerProject>('planner_create_project', { project: { title } }), true);
      if (!made) return;
      mode = null;
      await onreload();
      // The new folder is chosen, so the next task added goes into it.
      selected = made.id;
      onsaved(`‘${folderName(made)}’ 폴더를 만들었습니다.`);
      await focus(`planner-folder-${made.id}`);
      return;
    }
    const folder = current;
    if (!folder) return;
    if (title === folderName(folder)) {
      await close();
      return;
    }
    const renamed = await write(() => invoke<PlannerProject>('planner_update_project', { id: folder.id, patch: { title }, expectedVersion: folder.version }), true);
    if (!renamed) return;
    mode = null;
    await onreload();
    onsaved('폴더 이름을 바꿨습니다.');
    await focus('planner-folder-rename');
  }

  // Archiving is undone from 보관한 폴더 보기, so it is not confirmed first.
  async function archive() {
    const folder = current;
    if (!folder || busy) return;
    const done = await write(() => invoke<PlannerProject>('planner_update_project', { id: folder.id, patch: { archived: true }, expectedVersion: folder.version }), false);
    if (!done) return;
    // Its chip leaves the row unless archived folders are shown.
    if (!showArchived) selected = '';
    await onreload();
    onsaved(`‘${folderName(done)}’ 폴더를 보관했습니다. 안의 할 일은 그대로 남고, 보관한 폴더 보기에서 되살릴 수 있습니다.`);
    await focus(selected ? 'planner-folder-restore' : 'planner-folder-all');
  }

  async function restore() {
    const folder = current;
    if (!folder || busy) return;
    const back = await write(() => invoke<PlannerProject>('planner_update_project', { id: folder.id, patch: { archived: false }, expectedVersion: folder.version }), false);
    if (!back) return;
    await onreload();
    onsaved(`‘${folderName(back)}’ 폴더를 되살렸습니다.`);
    await focus('planner-folder-archive');
  }
</script>

<svelte:window onkeydown={escape} />

<div class="folder-bar">
  <div class="folder-chips" role="group" aria-label="폴더">
    <button type="button" class="chip folder-chip" id="planner-folder-all" aria-pressed={selected === ''} {disabled} onclick={() => choose('')}>전체 <span class="chip-count">{total}</span></button>
    {#each shown as folder (folder.id)}
      <button type="button" class="chip folder-chip" class:archived={folder.archived} id={`planner-folder-${folder.id}`} aria-pressed={selected === folder.id} {disabled} title={folderName(folder)} onclick={() => choose(folder.id)}>
        <span class="folder-name">{folderName(folder)}</span>{#if folder.archived}<span class="folder-note"> 보관됨</span>{/if} <span class="chip-count">{counts[folder.id] ?? 0}</span>
      </button>
    {/each}
    <button type="button" class="chip folder-new" id="planner-folder-new" disabled={disabled || busy || mode !== null} onclick={() => void open('new')}><Icon name="plus" size={13} />새 폴더</button>
  </div>
  {#if (current && mode === null) || archivedCount || showArchived}
    <div class="folder-tools">
      {#if current && mode === null}
        {@const label = folderName(current)}
        {#if !current.archived}<button type="button" class="text-button" id="planner-folder-rename" disabled={disabled || busy} aria-label={`${label} 폴더 이름 바꾸기`} onclick={() => void open('rename')}>이름 바꾸기</button>{/if}
        {#if current.kind !== 'inbox'}
          {#if current.archived}<button type="button" class="text-button" id="planner-folder-restore" disabled={disabled || busy} aria-label={`${label} 폴더 되살리기`} onclick={() => void restore()}>되살리기</button>
          {:else}<button type="button" class="text-button" id="planner-folder-archive" disabled={disabled || busy} aria-label={`${label} 폴더 보관`} onclick={() => void archive()}>보관</button>{/if}
        {/if}
      {/if}
      {#if archivedCount || showArchived}<label class="archive-checkbox folder-toggle"><input type="checkbox" bind:checked={showArchived} {disabled} />보관한 폴더 보기</label>{/if}
    </div>
  {/if}
</div>
{#if mode}
  <form class="folder-form" novalidate onsubmit={submit} transition:slide>
    <label class="folder-field"><span class="field-label">{mode === 'new' ? '새 폴더 이름' : '폴더 이름'}</span><input id="planner-folder-name" bind:value={name} maxlength="200" placeholder="예: 졸업 논문" /></label>
    {#if mode === 'rename' && current?.kind === 'inbox'}<p class="footnote folder-footnote">폴더를 고르지 않은 할 일이 들어가는 기본 폴더입니다. 이름은 바꿀 수 있지만 보관할 수는 없습니다.</p>{/if}
    {#if formError}<p class="archive-error" role="alert">{formError}</p>{/if}
    <div class="folder-actions">
      <button type="button" class="button secondary small" onclick={() => void close()}>취소</button>
      <button class="button small" disabled={busy || !name.trim()}>{mode === 'new' ? '만들기' : '저장'}</button>
    </div>
  </form>
{/if}
{#if error}<p class="archive-error folder-error" role="alert">{error}</p>{/if}

<style>
  .folder-bar { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 6px 12px; }
  .folder-chips { display: flex; flex-wrap: wrap; align-items: center; gap: 4px; min-width: 0; max-width: 100%; }
  .folder-chip { max-width: 100%; }
  .folder-name { display: inline-block; max-width: 220px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; vertical-align: bottom; }
  .folder-chip.archived:not([aria-pressed=true]) { color: var(--muted); }
  .folder-note { font-size: 11px; font-weight: 400; }
  .folder-new { display: inline-flex; align-items: center; gap: 3px; padding: 0 9px 0 7px; border: 1px dashed var(--line-strong); }
  .folder-tools { display: flex; flex-wrap: wrap; align-items: center; gap: 2px 12px; margin-left: auto; }
  .folder-toggle { padding-bottom: 0; }
  .folder-form { display: grid; gap: 8px; max-width: 420px; padding: 12px; border: 1px solid var(--line); border-radius: 8px; background: var(--surface); }
  .folder-field { display: grid; gap: 4px; min-width: 0; }
  .folder-field .field-label { margin-bottom: 0; color: var(--secondary); }
  .folder-field input { width: 100%; min-width: 0; font: inherit; font-size: 13px; color: var(--text); background: var(--field); border: 1px solid var(--line-strong); border-radius: 6px; padding: 4px 8px; }
  .folder-footnote { margin: 0; }
  .folder-actions { display: flex; justify-content: flex-end; gap: 6px; }
  .folder-error { padding-block: 0; }
  /* The phone (PHASE6-PLAN §2.1): the chips are one row that slides sideways under the finger, out to
     the screen's edges, rather than wrapping; the chips, tools and form controls are at least 44 px. */
  :global(:root[data-form=phone]) .folder-bar { display: grid; gap: 4px; }
  :global(:root[data-form=phone]) .folder-chips { flex-wrap: nowrap; gap: 6px; max-width: none; margin: 0 calc(-1 * var(--gutter)); padding: 0 var(--gutter); overflow-x: auto; overscroll-behavior-x: contain; scroll-padding-inline: var(--gutter); scrollbar-width: none; }
  :global(:root[data-form=phone]) .folder-chips::-webkit-scrollbar { display: none; }
  :global(:root[data-form=phone]) .folder-chips .chip { flex: none; height: 44px; padding: 0 14px; border-radius: 22px; font-size: 14px; }
  :global(:root[data-form=phone]) .folder-chips .folder-new { padding: 0 14px 0 11px; }
  :global(:root[data-form=phone]) .folder-name { max-width: 180px; }
  :global(:root[data-form=phone]) .folder-tools { margin-left: 0; }
  :global(:root[data-form=phone]) .folder-tools .text-button, :global(:root[data-form=phone]) .folder-toggle { min-height: 44px; }
  :global(:root[data-form=phone]) .folder-toggle { display: inline-flex; align-items: center; gap: 8px; font-size: 15px; }
  :global(:root[data-form=phone]) .folder-form { max-width: none; }
  :global(:root[data-form=phone]) .folder-field input { min-height: 44px; font-size: 16px; }
  :global(:root[data-form=phone]) .folder-actions .button { flex: 1; min-height: 44px; font-size: 16px; }
</style>
