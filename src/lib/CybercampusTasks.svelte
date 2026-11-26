<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { CybercampusCourse, CybercampusNotification, CybercampusStatus, CybercampusTask, TodoPrefill } from './types';
  import CybercampusAlerts from './CybercampusAlerts.svelte';
  import CybercampusCourses from './CybercampusCourses.svelte';
  import { archiveError, kstInstant as instant, openTask, taskTodo, wallTime } from './archive-format';
  import { clock } from './clock.svelte';
  import { cybercampusPlan, type PlanRequest } from './planner';
  import Icon from './Icon.svelte';
  import { fade } from './motion';

  // `oncalendar` is set only while the calendar extension is on, `onplan` (계획 세우기) while the planner is.
  // `revision` is App's count of device sync rounds that wrote here: the list reads again. `onnotice` opens an archived
  // notice in the reader (a notification of it, below).
  let { desktop, onsettings, oncalendar, onplan, onnotice, revision = 0 }: {
    desktop: boolean; onsettings: () => void; oncalendar?: (prefill: TodoPrefill) => void; onplan?: (request: PlanRequest) => void;
    onnotice?: (documentId: number) => void; revision?: number;
  } = $props();
  // 알림 and 강좌 자료 read eClass when shown (DECISIONS U35); 과제·마감 is what the last sync stored.
  type View = 'tasks' | 'alerts' | 'courses';
  let view = $state<View>('tasks');
  let status = $state<CybercampusStatus | null>(null);
  let statusError = $state('');
  let course = $state<string | null>(null);
  let courseTab = $state<'materials' | 'syllabus'>('materials');
  // The synced term's courses, plus one a notification named that the last sync did not list.
  let extraCourse = $state<{ course_key: string; name: string } | null>(null);
  let courses = $derived.by(() => {
    const list: { course_key: string; name: string }[] = (status?.courses ?? []).map((item: CybercampusCourse) => ({ course_key: item.course_key, name: item.name }));
    if (extraCourse && !list.some((item) => item.course_key === extraCourse!.course_key)) list.push(extraCourse);
    return list;
  });
  async function show(next: View) {
    view = next;
    if (next === 'tasks') return;
    statusError = '';
    try {
      status = await invoke<CybercampusStatus>('cybercampus_status');
      if (!course && status.courses.length) course = status.courses[0].course_key;
    } catch (reason) {
      statusError = archiveError(reason);
    }
  }
  async function openAlert(row: CybercampusNotification) {
    const target = row.target;
    if (target.kind === 'notice' && onnotice) { onnotice(target.document_id); return; }
    if (target.kind === 'tasks') { view = 'tasks'; return; }
    if (!courses.some((item) => item.course_key === row.course_key)) extraCourse = { course_key: row.course_key, name: row.course || '알림의 강좌' };
    course = row.course_key;
    courseTab = target.kind === 'syllabus' ? 'syllabus' : 'materials';
    await show('courses');
  }
  let tasks = $state<CybercampusTask[]>([]);
  let loading = $state(true);
  let error = $state('');
  let now = $state(Date.now());
  // One pass splits the list, so the history is not found by scanning `upcoming` for every task.
  let split = $derived.by(() => {
    const open: CybercampusTask[] = [];
    const closed: CybercampusTask[] = [];
    for (const task of tasks) {
      (openTask(task, now) ? open : closed).push(task);
    }
    return {
      upcoming: open.sort((a, b) => (a.due_at ?? '9999').localeCompare(b.due_at ?? '9999')),
      rest: closed.sort((a, b) => (b.due_at ?? '').localeCompare(a.due_at ?? '')),
    };
  });
  let upcoming = $derived(split.upcoming);
  let rest = $derived(split.rest);

  let mounted = false;
  let revisionSeen = untrack(() => revision);
  $effect(() => {
    const count = revision;
    if (count === revisionSeen || !desktop) return;
    revisionSeen = count;
    void invoke<CybercampusTask[]>('cybercampus_tasks').then((value) => { if (mounted) tasks = value; }).catch(() => { /* The list read when the page opened stays. */ });
  });

  onMount(() => {
    let active = true;
    mounted = true;
    // Deadlines count down from the local clock alone; a hidden window's timer
    // may be throttled, so returning to it reads the clock at once.
    const tick = () => now = Date.now();
    const timer = window.setInterval(tick, 60_000);
    window.addEventListener('focus', tick);
    document.addEventListener('visibilitychange', tick);
    if (desktop) {
      void invoke<CybercampusTask[]>('cybercampus_tasks')
        .then((value) => { if (active) tasks = value; })
        .catch((reason) => { if (active) error = archiveError(reason); })
        .finally(() => { if (active) loading = false; });
    } else loading = false;
    return () => {
      active = false;
      mounted = false;
      window.clearInterval(timer);
      window.removeEventListener('focus', tick);
      document.removeEventListener('visibilitychange', tick);
    };
  });

  const weekdays = ['일', '월', '화', '수', '목', '금', '토'];
  function when(value: string) {
    const [year, month, day] = value.slice(0, 10).split('-').map(Number);
    const weekday = weekdays[new Date(Date.UTC(year, month - 1, day)).getUTCDay()];
    return `${month}월 ${day}일 (${weekday})${value.length > 10 ? ` ${wallTime(value.slice(11, 16), clock.format)}` : ''}`;
  }
  function remaining(value: string) {
    const left = instant(value) - now;
    if (left < 0) return '마감 지남';
    const hours = Math.floor(left / 3_600_000);
    if (hours < 24) return `${Math.max(hours, 0)}시간 남음`;
    // D-N counts KST calendar days, so it changes at midnight, not at the deadline's time of day.
    const today = new Date(now + 9 * 3_600_000).toISOString().slice(0, 10);
    return `D-${Math.round((Date.parse(value.slice(0, 10)) - Date.parse(today)) / 86_400_000)}`;
  }
  function progress(task: CybercampusTask) {
    if (task.submitted_at) return `${task.status ?? '제출'} · ${when(task.submitted_at)}`;
    return task.status ?? (task.pending ? '미완료' : '제출 기록 없음');
  }
</script>

{#snippet row(task: CybercampusTask, open: boolean)}
  {@const urgent = open && task.due_at !== null && instant(task.due_at) - now < 86_400_000}
  <li class="task" class:urgent>
    <span class="task-title">{#if task.label}<span class="task-label">{task.label}</span>{/if}{task.title}</span>
    <span class="notice-meta">
      <span>{task.course_name}</span>
      {#if task.week}<span>{task.week}주차</span>{/if}
      {#if task.due_at}<time datetime={task.due_at}>마감 {when(task.due_at)}</time>{#if open}<strong class="task-left">{remaining(task.due_at)}</strong>{/if}{:else}<span>마감 정보 없음</span>{/if}
      {#if task.late_due_at}<span>지각 제출 {when(task.late_due_at)}까지</span>{/if}
      <span>{progress(task)}</span>
    </span>
    {#if open && ((task.due_at && oncalendar) || onplan)}
      <span class="task-actions">
        {#if task.due_at && oncalendar}<button class="text-button" aria-label={`${task.title} 캘린더에 할 일로 추가`} onclick={() => oncalendar(taskTodo({ ...task, due_at: task.due_at! }))}>캘린더에 추가</button>{/if}
        {#if onplan}<button class="text-button" aria-label={`${task.title} 계획 세우기`} onclick={() => onplan(cybercampusPlan(task))}>계획 세우기</button>{/if}
      </span>
    {/if}
  </li>
{/snippet}

<div class="cybercampus-tasks" aria-busy={loading} in:fade>
  {#if desktop}
    <div class="segmented eclass-views" role="group" aria-label="사이버캠퍼스 보기">
      {#each [['tasks', '과제·마감'], ['alerts', '알림'], ['courses', '강좌 자료']] as [id, label] (id)}
        <button type="button" class:selected={view === id} aria-pressed={view === id} onclick={() => void show(id as View)}>{label}</button>
      {/each}
    </div>
  {/if}
  {#if view !== 'tasks'}
    {#if statusError}<p class="archive-error" role="alert">{statusError}</p>
    {:else if !status}<p class="loading" role="status">사이버캠퍼스 로그인 정보를 확인하는 중입니다…</p>
    {:else if !status.id || status.rejected}
      <div class="empty-state"><span class="empty-icon"><Icon name="lock" size={30} /></span>
        <h2>{status.id ? '사이버캠퍼스 로그인을 다시 저장해 주세요' : '사이버캠퍼스 로그인 정보가 없습니다'}</h2>
        <p>{status.id ? '사이버캠퍼스가 저장된 로그인 정보를 받아들이지 않아, 다시 저장하기 전에는 요청하지 않습니다.' : '설정의 사이버캠퍼스에서 학번과 비밀번호를 저장하면 알림과 강좌 자료를 불러올 수 있습니다.'}</p>
        <button class="button secondary" onclick={onsettings}>사이버캠퍼스 설정 <Icon name="arrow" size={16} /></button></div>
    {:else if view === 'alerts'}
      <CybercampusAlerts onopen={(row) => void openAlert(row)} {onsettings} />
    {:else}
      <CybercampusCourses {courses} bind:course bind:tab={courseTab} {onsettings} />
    {/if}
  {:else}
  <p class="footnote">사이버캠퍼스에서 마지막으로 가져온 과제와 할 일입니다. 제출은 사이버캠퍼스에서 해 주세요. 새로고침하면 최신 상태로 바뀝니다.</p>
  {#if error}<p class="archive-error" role="alert">{error}</p>{/if}
  {#if loading}<p class="loading" role="status">과제와 마감을 불러오는 중입니다…</p>
  {:else if !tasks.length}
    <div class="empty-state"><span class="empty-icon"><Icon name="check" size={30} /></span><h2>가져온 과제가 없습니다</h2><p>{desktop ? '설정의 게시판에서 사이버캠퍼스 로그인 정보를 저장하고 강의 공지를 구독한 뒤 새로고침하면 이번 학기 과제와 마감을 가져옵니다.' : '데스크톱 앱에서 사이버캠퍼스 과제를 가져올 수 있습니다.'}</p>{#if desktop}<button class="button secondary" onclick={onsettings}>게시판 설정하기 <Icon name="arrow" size={16} /></button>{/if}</div>
  {:else}
    <h2 class="settings-group-title">해야 할 일 {upcoming.length}개</h2>
    {#if upcoming.length}<ul class="notice-list" aria-label="해야 할 일">{#each upcoming as task (`${task.course_key}-${task.category}-${task.item_id}`)}{@render row(task, true)}{/each}</ul>
    {:else}<p class="muted">마감 전인 할 일이 없습니다.</p>{/if}
    {#if rest.length}
      <details class="task-history">
        <summary>제출했거나 마감이 지난 항목 {rest.length}개</summary>
        <ul class="notice-list" aria-label="제출했거나 마감이 지난 항목">{#each rest as task (`${task.course_key}-${task.category}-${task.item_id}`)}{@render row(task, false)}{/each}</ul>
      </details>
    {/if}
  {/if}
  {/if}
</div>

<style>
  .cybercampus-tasks { display: grid; gap: 12px; max-width: 820px; min-width: 0; }
  .cybercampus-tasks > :global(*) { min-width: 0; }
  .eclass-views { justify-self: start; }
  .task { display: grid; gap: 4px; padding: 11px 22px; }
  .task-title { font-size: 14px; font-weight: 600; line-height: 1.5; color: var(--text); overflow-wrap: anywhere; }
  .task-label { margin-right: 8px; font-size: 11px; font-weight: 600; color: var(--secondary); }
  .task-left { font-weight: 650; color: var(--text); }
  .urgent .task-left { color: var(--danger); }
  .task-actions { justify-self: start; display: flex; flex-wrap: wrap; gap: 2px 8px; }
  .task-history summary { cursor: pointer; padding: 8px 0; font-size: 13px; color: var(--secondary); }
  /* The phone (PHASE6-PLAN §2.1–2.2): one column of rows, text two steps up, actions a thumb's size. */
  :global(:root[data-form=phone]) .task { padding: 12px 4px; }
  :global(:root[data-form=phone]) .task-title { font-size: 16px; }
  :global(:root[data-form=phone]) .task-label { font-size: 13px; }
  :global(:root[data-form=phone]) .task .notice-meta { font-size: 13px; }
  :global(:root[data-form=phone]) .task-actions { gap: 0 12px; margin-top: -4px; }
  :global(:root[data-form=phone]) .task-actions .text-button { min-height: 44px; font-size: 15px; }
  :global(:root[data-form=phone]) .task-history summary { display: flex; align-items: center; min-height: 44px; padding: 0; font-size: 15px; }
  :global(:root[data-form=phone]) .cybercampus-tasks :is(.footnote, .muted, .archive-error, .loading) { font-size: 14px; line-height: 1.7; }
  :global(:root[data-form=phone]) .cybercampus-tasks .settings-group-title { font-size: 16px; }
  :global(:root[data-form=phone]) .empty-state p { font-size: 14px; }
  :global(:root[data-form=phone]) .empty-state .button { min-height: 44px; }
  :global(:root[data-form=phone]) .eclass-views { justify-self: stretch; display: grid; grid-auto-flow: column; grid-auto-columns: minmax(0, 1fr); }
  :global(:root[data-form=phone]) .eclass-views button { min-height: 44px; font-size: 15px; }
</style>
