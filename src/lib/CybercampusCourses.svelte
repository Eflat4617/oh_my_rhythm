<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { CybercampusMaterialPost, CybercampusSyllabus } from './types';
  import { archiveError } from './archive-format';
  import { saveCybercampusFile } from './cybercampus-files';
  import { safeFragment } from './safe-fragment';
  import Icon from './Icon.svelte';
  import { fade } from './motion';

  type CourseTab = 'materials' | 'syllabus';
  // A course's 강의자료 and 강의계획서, read from eClass when shown (DECISIONS U35); nothing is kept. A file is downloaded
  // only when the person saves it, to the place they pick. `courses` are the synced term's (cybercampus_status).
  let { courses, course = $bindable(), tab = $bindable(), onsettings }: {
    courses: { course_key: string; name: string }[]; course: string | null; tab: CourseTab; onsettings: () => void;
  } = $props();
  let loading = $state(false);
  let error = $state('');
  let feedback = $state('');
  let posts = $state<CybercampusMaterialPost[] | null>(null);
  let syllabus = $state<CybercampusSyllabus | null>(null);
  let saving = $state<string | null>(null);
  let generation = 0;
  let disposed = false;
  let loginProblem = $derived(/로그인/.test(error));
  let courseName = $derived(courses.find((item) => item.course_key === course)?.name ?? '');
  // Posts of one week heading and period stay together, in page order.
  let weeks = $derived.by(() => {
    const result: { label: string; period: string | null; posts: CybercampusMaterialPost[] }[] = [];
    for (const post of posts ?? []) {
      const label = post.week ?? '주차 없음';
      const last = result[result.length - 1];
      if (last && last.label === label && last.period === post.period) last.posts.push(post);
      else result.push({ label, period: post.period, posts: [post] });
    }
    return result;
  });
  let safeSyllabus = $derived(syllabus?.html.trim() ? safeFragment(syllabus.html) : '');

  async function load() {
    const request = ++generation;
    const key = course;
    const view = tab;
    posts = null;
    syllabus = null;
    error = '';
    feedback = '';
    if (!key) { loading = false; return; }
    loading = true;
    try {
      if (view === 'materials') {
        const value = await invoke<CybercampusMaterialPost[]>('cybercampus_materials', { courseKey: key });
        if (!disposed && request === generation) posts = value;
      } else {
        const value = await invoke<CybercampusSyllabus>('cybercampus_syllabus', { courseKey: key });
        if (!disposed && request === generation) syllabus = value;
      }
    } catch (reason) {
      if (!disposed && request === generation) error = archiveError(reason);
    } finally {
      if (!disposed && request === generation) loading = false;
    }
  }
  $effect(() => {
    void course;
    void tab;
    untrack(() => void load());
  });
  onDestroy(() => {
    disposed = true;
    if (loading) void invoke('cybercampus_cancel_read').catch(() => { /* The read ends on its own. */ });
  });

  async function saveFile(url: string, name: string) {
    if (!course || saving) return;
    saving = url;
    error = '';
    feedback = '';
    try {
      feedback = await saveCybercampusFile(course, url, name);
    } catch (reason) {
      error = archiveError(reason);
    } finally {
      saving = null;
    }
  }
  function links(node: HTMLElement) {
    const click = (event: MouseEvent) => {
      const link = event.target instanceof Element ? event.target.closest<HTMLAnchorElement>('a[data-external-url]') : null;
      if (!link) return;
      event.preventDefault();
      void invoke('archive_open_original', { url: link.dataset.externalUrl }).catch((reason) => { error = archiveError(reason); });
    };
    node.addEventListener('click', click);
    return { destroy() { node.removeEventListener('click', click); } };
  }
</script>

<div class="eclass-courses" aria-busy={loading} in:fade>
  {#if !courses.length}
    <div class="empty-state"><span class="empty-icon"><Icon name="boards" size={30} /></span><h2>가져온 강좌가 없습니다</h2><p>설정의 사이버캠퍼스에서 강의 공지를 구독하고 새로고침하면 이번 학기 강좌를 가져옵니다. 그 뒤 강좌마다 강의자료와 강의계획서를 볼 수 있습니다.</p><button class="button secondary" onclick={onsettings}>사이버캠퍼스 설정 <Icon name="arrow" size={16} /></button></div>
  {:else}
    <div class="eclass-course-bar">
      <div class="eclass-course-field"><label class="field-label" for="eclass-course">강좌</label>
        <select id="eclass-course" bind:value={course} disabled={saving !== null}>{#each courses as item (item.course_key)}<option value={item.course_key}>{item.name}</option>{/each}</select>
      </div>
      <div class="segmented" role="group" aria-label="강좌 자료 보기">
        <button type="button" class:selected={tab === 'materials'} aria-pressed={tab === 'materials'} disabled={saving !== null} onclick={() => { tab = 'materials'; }}>강의자료</button>
        <button type="button" class:selected={tab === 'syllabus'} aria-pressed={tab === 'syllabus'} disabled={saving !== null} onclick={() => { tab = 'syllabus'; }}>강의계획서</button>
      </div>
      <button type="button" class="text-button" disabled={loading || saving !== null} onclick={() => void load()}>다시 불러오기</button>
    </div>
    <p class="footnote">열 때마다 사이버캠퍼스에서 읽고, Rhythm에 따로 보관하지 않습니다. 파일은 저장을 누를 때만 받아 고른 곳에 저장합니다.</p>
    {#if loading}
      <p class="loading" role="status">{courseName} {tab === 'materials' ? '강의자료를' : '강의계획서를'} 사이버캠퍼스에서 불러오는 중입니다…</p>
    {:else if error && !posts && !syllabus}
      <p class="archive-error" role="alert">{error}</p>
      <div class="eclass-retry">
        {#if loginProblem}<button type="button" class="button secondary small" onclick={onsettings}>사이버캠퍼스 로그인 설정</button>{/if}
        <button type="button" class="button secondary small" onclick={() => void load()}>다시 불러오기</button>
      </div>
    {:else if tab === 'materials' && posts}
      {#if !posts.length}
        <p class="muted">이 강좌에는 올라온 강의자료가 없습니다.</p>
      {:else}
        {#each weeks as week, index (index)}
          <section class="material-week" aria-label={week.label + (week.period ? ' ' + week.period : '')}>
            <h3 class="settings-group-title">{week.label}{#if week.period}<span class="material-period">{week.period}</span>{/if}</h3>
            <ul class="notice-list">
              {#each week.posts as post, at (at)}
                <li class="material">
                  <span class="material-title">{post.title}</span>
                  {#if post.files.length}
                    <ul class="material-files" aria-label={post.title + ' 파일'}>
                      {#each post.files as item (item.url)}
                        <li><span class="material-file"><Icon name="notes" size={14} /><span>{item.name}</span>{#if item.size}<span class="notice-meta">{item.size}</span>{/if}</span>
                          <button type="button" class="text-button" aria-label={item.name + ' 저장'} disabled={saving !== null} onclick={() => void saveFile(item.url, item.name)}>{saving === item.url ? '받는 중…' : '저장'}</button></li>
                      {/each}
                    </ul>
                  {:else}<span class="notice-meta">첨부 파일 없음</span>{/if}
                </li>
              {/each}
            </ul>
          </section>
        {/each}
      {/if}
    {:else if tab === 'syllabus' && syllabus}
      {#if syllabus.missing}
        <p class="muted">이 강좌의 강의계획서가 사이버캠퍼스에 아직 없습니다.</p>
      {:else}
        <dl class="syllabus-facts">
          {#if syllabus.professor}<div><dt>담당 교수</dt><dd>{syllabus.professor}</dd></div>{/if}
          {#if syllabus.email}<div><dt>이메일</dt><dd>{syllabus.email}</dd></div>{/if}
        </dl>
        {#if syllabus.file}
          <div class="syllabus-file"><span class="material-file"><Icon name="notes" size={14} /><span>{syllabus.file.name}</span></span>
            <button type="button" class="button secondary small" disabled={saving !== null} onclick={() => { if (syllabus?.file) void saveFile(syllabus.file.url, syllabus.file.name); }}>{saving === syllabus.file.url ? '받는 중…' : '계획서 파일 저장'}</button></div>
        {:else}<p class="muted">첨부된 계획서 파일이 없습니다.</p>{/if}
        {#if safeSyllabus}
          <details class="syllabus-page"><summary>사이버캠퍼스 강의계획서 화면의 글</summary>
            <!-- Backend-sanitized, then copied through safeFragment's allowlist; no images, links open only on a click. -->
            <div class="reader-body syllabus-body" use:links>{@html safeSyllabus}</div>
          </details>
        {/if}
      {/if}
    {/if}
    {#if error && (posts || syllabus)}<p class="archive-error" role="alert">{error}</p>{/if}
    <p class="archive-feedback" role="status" aria-live="polite">{feedback}</p>
  {/if}
</div>

<style>
  .eclass-courses { display: grid; gap: 10px; min-width: 0; }
  /* A wide plan table scrolls inside its box, never the page. */
  .eclass-courses > :global(*) { min-width: 0; }
  .eclass-course-bar { display: flex; flex-wrap: wrap; align-items: end; gap: 10px 14px; }
  .eclass-course-field { display: grid; gap: 4px; min-width: min(100%, 260px); }
  .eclass-course-field select { min-height: 32px; max-width: 100%; }
  .eclass-retry { display: flex; flex-wrap: wrap; gap: 8px; }
  .material-week { display: grid; gap: 4px; }
  .material-period { margin-left: 8px; font-weight: 400; color: var(--secondary); }
  .material { display: grid; gap: 6px; padding: 10px 22px; }
  .material-title { font-size: 14px; font-weight: 600; line-height: 1.5; color: var(--text); overflow-wrap: anywhere; }
  .material-files { display: grid; gap: 4px; margin: 0; padding: 0; list-style: none; }
  .material-files li { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 4px 12px; }
  .material-file { display: inline-flex; align-items: center; gap: 6px; min-width: 0; font-size: 13px; color: var(--text); overflow-wrap: anywhere; }
  .syllabus-facts { display: grid; gap: 6px; margin: 0; }
  .syllabus-facts div { display: flex; flex-wrap: wrap; gap: 10px; }
  .syllabus-facts dt { min-width: 72px; font-size: 13px; color: var(--secondary); }
  .syllabus-facts dd { margin: 0; font-size: 14px; color: var(--text); overflow-wrap: anywhere; }
  .syllabus-file { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px 12px; }
  .syllabus-page summary { cursor: pointer; padding: 8px 0; font-size: 13px; color: var(--secondary); }
  .syllabus-page { min-width: 0; }
  .syllabus-body { overflow-x: auto; max-width: 100%; }
  /* The phone (PHASE6-PLAN §2.1–2.2): one column, text two steps up, controls a thumb's size. */
  :global(:root[data-form=phone]) .eclass-course-bar { display: grid; align-items: stretch; }
  :global(:root[data-form=phone]) .eclass-course-field select { min-height: 44px; font-size: 16px; }
  :global(:root[data-form=phone]) .eclass-course-field .field-label { font-size: 14px; }
  :global(:root[data-form=phone]) .eclass-courses .segmented button { min-height: 44px; font-size: 15px; }
  :global(:root[data-form=phone]) .eclass-courses :is(.text-button, .button) { min-height: 44px; font-size: 15px; }
  :global(:root[data-form=phone]) .material { padding: 12px 4px; }
  :global(:root[data-form=phone]) .material-title { font-size: 16px; }
  :global(:root[data-form=phone]) .material-file { font-size: 15px; }
  :global(:root[data-form=phone]) .material-files .text-button { min-width: 56px; padding-inline: 8px; }
  :global(:root[data-form=phone]) .syllabus-facts :is(dt, dd) { font-size: 15px; }
  :global(:root[data-form=phone]) .syllabus-page summary { display: flex; align-items: center; min-height: 44px; padding: 0; font-size: 15px; }
  :global(:root[data-form=phone]) .eclass-courses :is(.footnote, .muted, .archive-error, .loading, .archive-feedback, .notice-meta) { font-size: 14px; line-height: 1.7; }
</style>
