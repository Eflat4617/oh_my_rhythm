<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { CybercampusNotification } from './types';
  import { archiveError, wallTime } from './archive-format';
  import { clock } from './clock.svelte';
  import Icon from './Icon.svelte';
  import { fade } from './motion';

  // The notification list of all courses, read from eClass when shown (DECISIONS U35); nothing is kept and no OS
  // notification comes from it. A row leads to what it announces where the app has it: the archived notice, 과제·마감,
  // or the course's 강의자료 or 강의계획서, else the course.
  let { onopen, onsettings }: {
    onopen: (row: CybercampusNotification) => void; onsettings: () => void;
  } = $props();
  let rows = $state<CybercampusNotification[] | null>(null);
  let loading = $state(true);
  let error = $state('');
  let disposed = false;
  let generation = 0;
  let loginProblem = $derived(/로그인/.test(error));

  async function load() {
    const request = ++generation;
    loading = true;
    error = '';
    try {
      const value = await invoke<CybercampusNotification[]>('cybercampus_notifications');
      if (!disposed && request === generation) rows = value;
    } catch (reason) {
      if (!disposed && request === generation) error = archiveError(reason);
    } finally {
      if (!disposed && request === generation) loading = false;
    }
  }
  onMount(() => { void load(); });
  onDestroy(() => {
    disposed = true;
    if (loading) void invoke('cybercampus_cancel_read').catch(() => { /* The read ends on its own. */ });
  });

  function when(row: CybercampusNotification) {
    if (!row.at) return row.posted;
    const month = Number(row.at.slice(5, 7));
    const day = Number(row.at.slice(8, 10));
    return `${month}월 ${day}일${row.at.length > 10 ? ' ' + wallTime(row.at.slice(11, 16), clock.format) : ''}`;
  }
  const leads: Record<CybercampusNotification['target']['kind'], string> = {
    notice: '공지 열기', tasks: '과제·마감 보기', materials: '강의자료 보기', syllabus: '강의계획서 보기', course: '강좌 자료 보기',
  };
</script>

<div class="eclass-alerts" aria-busy={loading} in:fade>
  <div class="eclass-alerts-bar">
    <p class="footnote">사이버캠퍼스의 전체 강좌 알림 가운데 최근 20개입니다. 열 때마다 사이버캠퍼스에서 읽고, Rhythm은 이 목록으로 알림을 보내지 않습니다.</p>
    <button type="button" class="text-button" disabled={loading} onclick={() => void load()}>다시 불러오기</button>
  </div>
  {#if loading && !rows}
    <p class="loading" role="status">사이버캠퍼스 알림을 불러오는 중입니다…</p>
  {:else if error && !rows}
    <p class="archive-error" role="alert">{error}</p>
    <div class="eclass-alerts-retry">
      {#if loginProblem}<button type="button" class="button secondary small" onclick={onsettings}>사이버캠퍼스 로그인 설정</button>{/if}
      <button type="button" class="button secondary small" onclick={() => void load()}>다시 불러오기</button>
    </div>
  {:else if rows && !rows.length}
    <div class="empty-state"><span class="empty-icon"><Icon name="bell" size={30} /></span><h2>새 알림이 없습니다</h2><p>사이버캠퍼스에 새 공지, 자료, 과제가 올라오면 여기에 보입니다.</p></div>
  {:else if rows}
    {#if error}<p class="archive-error" role="alert">{error}</p>{/if}
    <ul class="notice-list" aria-label="사이버캠퍼스 알림">
      {#each rows as row, index (index)}
        <li>
          <button type="button" class="alert-row" class:unread={!row.read} aria-label={(row.read ? '' : '읽지 않음, ') + (row.kind ? row.kind + ', ' : '') + row.title + ', ' + row.course + ', ' + when(row) + ', ' + leads[row.target.kind]} onclick={() => onopen(row)}>
            <span class="alert-title">{#if row.kind}<span class="task-label">{row.kind}</span>{/if}{row.title}</span>
            <span class="notice-meta"><span>{row.course}</span><span>{when(row)}</span><span class="alert-lead">{leads[row.target.kind]}</span></span>
          </button>
        </li>
      {/each}
    </ul>
  {/if}
</div>

<style>
  .eclass-alerts { display: grid; gap: 10px; }
  .eclass-alerts-bar { display: flex; flex-wrap: wrap; align-items: baseline; justify-content: space-between; gap: 6px 12px; }
  .eclass-alerts-bar .footnote { margin: 0; flex: 1 1 320px; }
  .eclass-alerts-retry { display: flex; flex-wrap: wrap; gap: 8px; }
  .alert-row { display: grid; gap: 4px; width: 100%; padding: 11px 22px; border: 0; background: none; text-align: left; font: inherit; color: inherit; cursor: pointer; }
  .alert-row:hover { background: var(--hover, var(--sidebar)); }
  .alert-row:focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }
  .alert-title { font-size: 14px; font-weight: 500; line-height: 1.5; color: var(--secondary); overflow-wrap: anywhere; }
  .unread .alert-title { font-weight: 600; color: var(--text); }
  .task-label { margin-right: 8px; font-size: 11px; font-weight: 600; color: var(--secondary); }
  .alert-lead { color: var(--accent); }
  /* The phone (PHASE6-PLAN §2.1–2.2): rows a thumb's size, text two steps up. */
  :global(:root[data-form=phone]) .alert-row { min-height: 56px; padding: 12px 4px; }
  :global(:root[data-form=phone]) .alert-title { font-size: 16px; }
  :global(:root[data-form=phone]) .task-label { font-size: 13px; }
  :global(:root[data-form=phone]) .eclass-alerts :is(.text-button, .button) { min-height: 44px; font-size: 15px; }
  :global(:root[data-form=phone]) .eclass-alerts :is(.footnote, .archive-error, .loading, .notice-meta) { font-size: 14px; line-height: 1.7; }
</style>
