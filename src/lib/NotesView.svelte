<script module lang="ts">
  import type { PlannerNoteTargetKind, PlannerTask } from './types';

  /**
   * What 노트 lists: the notes linked to one goal, folder or task. A 할 일 row
   * brings its task, whose memo 메모를 노트로 옮기기 copies.
   */
  export interface NoteScope { kind: PlannerNoteTargetKind; id: string; title: string; task?: PlannerTask }
</script>

<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { PlannerGoal, PlannerGoalPage, PlannerNote, PlannerNoteAiUsage, PlannerNoteAiUsagePage, PlannerNoteCreate, PlannerNoteLink, PlannerNotePage, PlannerNoteQuery, PlannerProject, PlannerProjectPage } from './types';
  import { wallTime } from './archive-format';
  import { clock } from './clock.svelte';
  import { confirmAction } from './confirm';
  import { folderName, instantLabel, isStale, plannerError, plannerErrorCode, systemZone, zonedParts } from './planner';
  import Hint from './Hint.svelte';
  import Highlighted from './Highlighted.svelte';
  import Icon from './Icon.svelte';
  import { backLayer } from './back';
  import { fade } from './motion';
  import { isAndroid } from './platform';

  // 노트, added by the planner extension (PHASE3-PLAN §2.8): the planner's
  // notes, listed by the latest change or, with a search, best match first,
  // and narrowed to the notes of one goal, folder or task. One note at a time
  // opens beside the list (below 900 px in place of it). The body is Markdown
  // text shown as written, never rendered. 저장 writes the title and body;
  // leaving the note (another note, 새 노트, the list, another page) saves it
  // too, and a note without a title is dropped only when confirmed. Links,
  // the AI permission and deletion write at once. Each write carries the
  // version last read; a stale one reads the note again, keeps what was typed
  // and says so. Deleted notes never go to 휴지통.
  let { desktop, request = null, onrequested, revision = 0 }: {
    desktop: boolean;
    // From a 할 일 row: the notes of that task; handled once.
    request?: NoteScope | null;
    onrequested?: () => void;
    // App's count of device sync rounds that wrote here: the list and the link targets read again
    // (an open note keeps its draft; a save against an older version is refused as stale).
    revision?: number;
  } = $props();

  type Target = { kind: PlannerNoteTargetKind; id: string; title: string };
  type Draft = { title: string; body_md: string };

  const PAGE = 50;
  const kinds: Record<PlannerNoteTargetKind, string> = { goal: '목표', project: '폴더', task: '할 일' };
  const goalStates: Record<PlannerGoal['status'], string> = { active: '', completed: ' · 완료', archived: ' · 보관됨' };
  const usageStates: Record<PlannerNoteAiUsage['status'], string> = {
    pending: '보내는 중', succeeded: '보냄', failed: '실패', budget_exceeded: '예산 초과로 멈춤', cancelled: '취소됨',
  };
  const STALE = '그사이 다른 곳에서 이 노트가 바뀌어 최신 내용을 다시 불러왔습니다. 고친 내용은 남겨 두었으니 확인한 뒤 다시 저장해 주세요.';
  const STALE_ACTION = '그사이 다른 곳에서 이 노트가 바뀌어 최신 내용을 다시 불러왔습니다. 확인한 뒤 다시 시도해 주세요.';
  const MISSING = '이 노트는 그사이 다른 곳에서 삭제되었습니다.';

  let notes = $state<PlannerNote[]>([]);
  let nextCursor = $state<string | null>(null);
  let loading = $state(true);
  let loadingMore = $state(false);
  let loadFailed = $state(false);
  let error = $state('');
  let feedback = $state('');
  // The search field, and the query the list shows (trimmed; '' lists every note).
  let query = $state('');
  let searched = $state('');
  let scope = $state<NoteScope | null>(null);
  // What a note can be linked to; null until read, or when the read failed.
  let goals = $state<PlannerGoal[] | null>(null);
  let folders = $state<PlannerProject[] | null>(null);
  let tasks = $state<PlannerTask[] | null>(null);

  // The open note's id, '' for a new one not saved yet, null when none is open.
  let openId = $state<string | null>(null);
  // The open note as last read or written; null for a new one.
  let current = $state<PlannerNote | null>(null);
  let draft = $state<Draft>({ title: '', body_md: '' });
  // A new note's links and AI permission, written with it.
  let pending = $state<Target[]>([]);
  let pendingAllowed = $state(false);
  // The link picker's choice, as a target key.
  let pick = $state('');
  let editorError = $state('');
  let editorFeedback = $state('');
  let busy = $state(false);
  // The open note's AI usage, read when its disclosure opens.
  let usageOpen = $state(false);
  let usage = $state<PlannerNoteAiUsage[] | null>(null);
  let usageCursor = $state<string | null>(null);
  let usageLoading = $state(false);
  let usageError = $state('');

  // The phone (PHASE6-PLAN §2.1): the open note takes the list's place at any width, and the back
  // button returns to the list as 노트 목록 does, saving the note first.
  const phone = isAndroid;
  let active = true;
  let loadRequest = 0;
  let usageRequest = 0;
  let searchTimer: number | undefined;
  const zone = systemZone();

  let saved = $derived<Draft>(current ? { title: current.title, body_md: current.body_md } : { title: '', body_md: '' });
  let dirty = $derived(openId !== null && (draft.title !== saved.title || draft.body_md !== saved.body_md));
  let titled = $derived(draft.title.trim().length > 0);
  let allowed = $derived(openId === '' ? pendingAllowed : current?.llm_allowed ?? false);
  let terms = $derived(searched.normalize('NFKC').toLowerCase().split(/[^\p{Alphabetic}\p{N}]+/u).filter(Boolean));
  let scopeKey = $derived(scope ? keyOf(scope.kind, scope.id) : '');
  // The task the list is narrowed to, as last read: its memo can become a note.
  let scopeTask = $derived(scope?.kind === 'task' ? tasks?.find((task) => task.id === scope?.id) ?? scope.task ?? null : null);
  let promotable = $derived(Boolean(scopeTask?.description?.trim())
    && !notes.some((note) => note.source === 'task_description' && note.source_task_id === scopeTask?.id));
  // Every goal, the folders not archived and the open tasks, by kind.
  let targets = $derived.by(() => {
    const groups: { kind: PlannerNoteTargetKind; items: Target[] }[] = [];
    if (goals) groups.push({ kind: 'goal', items: goals.map((goal) => ({ kind: 'goal', id: goal.id, title: goal.title + goalStates[goal.status] })) });
    if (folders) groups.push({ kind: 'project', items: folders.filter((folder) => !folder.archived).map((folder) => ({ kind: 'project', id: folder.id, title: folderName(folder) })) });
    if (tasks) groups.push({ kind: 'task', items: tasks.map((task) => ({ kind: 'task', id: task.id, title: task.title })) });
    return groups;
  });
  // The filter offers the targets and, whatever it is, the one the list is narrowed to.
  let filterGroups = $derived.by(() => {
    const groups = targets.map((group) => ({ ...group, items: [...group.items] }));
    if (scope && !groups.some((group) => group.items.some((item) => keyOf(item.kind, item.id) === scopeKey))) {
      const target = { kind: scope.kind, id: scope.id, title: scope.title };
      const group = groups.find((item) => item.kind === scope?.kind);
      if (group) group.items.unshift(target);
      else groups.push({ kind: scope.kind, items: [target] });
    }
    return groups;
  });
  let linkedKeys = $derived(new Set(openId === '' ? pending.map((target) => keyOf(target.kind, target.id))
    : (current?.links ?? []).map((link) => keyOf(link.target_kind, link.target_id))));
  let pickGroups = $derived(targets.map((group) => ({ ...group, items: group.items.filter((item) => !linkedKeys.has(keyOf(item.kind, item.id))) }))
    .filter((group) => group.items.length));
  let sourceTask = $derived(current?.source === 'task_description' && current.source_task_id
    ? tasks?.find((task) => task.id === current?.source_task_id)?.title
      ?? current.links.find((link) => link.target_kind === 'task' && link.target_id === current?.source_task_id)?.title ?? null
    : null);

  function keyOf(kind: PlannerNoteTargetKind, id: string): string {
    return kind + ':' + id;
  }

  function targetOf(key: string): Target | null {
    for (const group of filterGroups) {
      const found = group.items.find((item) => keyOf(item.kind, item.id) === key);
      if (found) return found;
    }
    return null;
  }

  // A link's name: the Inbox is 기본 폴더 until renamed, a deleted goal or task says so.
  function linkTitle(link: PlannerNoteLink): string {
    if (link.target_kind === 'project') {
      const folder = folders?.find((item) => item.id === link.target_id);
      return folder ? folderName(folder) : link.title ?? '폴더';
    }
    return link.title ?? (link.target_kind === 'goal' ? '삭제된 목표' : '삭제된 할 일');
  }

  // "오후 3:00" today, "11월 20일" this year, "2025년 11월 20일" before.
  function shortDate(instant: string): string {
    const now = zonedParts(Date.now(), zone);
    const { date, time } = zonedParts(Date.parse(instant), zone);
    if (date === now.date) return wallTime(time, clock.format);
    const [year, month, day] = date.split('-').map(Number);
    return (date.slice(0, 4) === now.date.slice(0, 4) ? '' : year + '년 ') + month + '월 ' + day + '일';
  }

  // The body from its first match on (or its start), whitespace folded, for the list.
  function snippetOf(note: PlannerNote): string {
    const body = [...note.body_md.replace(/\s+/g, ' ').trim()];
    if (!body.length) return '';
    const lower = body.map((character) => character.toLowerCase());
    const text = lower.join('');
    const found = terms.map((term) => text.indexOf(term)).filter((index) => index >= 0).sort((a, b) => a - b)[0] ?? -1;
    // indexOf counts UTF-16 units: back to code points.
    const at = found < 0 ? 0 : [...text.slice(0, found)].length;
    const start = at > 40 ? at - 30 : 0;
    return (start ? '…' : '') + body.slice(start, start + 160).join('');
  }

  function sizeLabel(bytes: number): string {
    return bytes < 1024 ? bytes.toLocaleString('ko-KR') + '바이트' : (bytes / 1024).toFixed(1) + 'KB';
  }

  async function focus(id: string) {
    await tick();
    document.getElementById(id)?.focus();
  }

  onMount(() => {
    if (desktop) {
      if (!request) void load();
      void readTargets();
    } else loading = false;
    return () => {
      active = false;
      window.clearTimeout(searchTimer);
      persist();
    };
  });

  let editorOpen = $derived(openId !== null);
  $effect(() => {
    if (phone && editorOpen) return backLayer(() => void close());
  });

  let revisionSeen = untrack(() => revision);
  $effect(() => {
    const count = revision;
    if (count === revisionSeen || !desktop) return;
    revisionSeen = count;
    untrack(() => { void load(); void readTargets(); });
  });

  // A 할 일 row's 노트: the list narrows to that task.
  $effect(() => {
    const asked = request;
    if (!asked || !desktop) return;
    untrack(() => {
      onrequested?.();
      scope = asked;
      void load();
    });
  });

  async function pages<T>(read: (cursor: string | null) => Promise<{ items: T[]; next_cursor: string | null }>): Promise<T[]> {
    const items: T[] = [];
    let cursor: string | null = null;
    do {
      const page: { items: T[]; next_cursor: string | null } = await read(cursor);
      items.push(...page.items);
      cursor = page.next_cursor;
    } while (cursor);
    return items;
  }

  // The goals, folders and open tasks a note can be linked to; each that fails is left out.
  async function readTargets() {
    const [goalList, folderList, taskList] = await Promise.all([
      pages((cursor) => invoke<PlannerGoalPage>('planner_list_goals', { query: cursor ? { limit: 100, cursor } : { limit: 100 } })).catch(() => null),
      pages((cursor) => invoke<PlannerProjectPage>('planner_list_projects', { query: cursor ? { limit: 100, cursor } : { limit: 100 } })).catch(() => null),
      invoke<PlannerTask[]>('planner_list_open_tasks').catch(() => null),
    ]);
    if (!active) return;
    goals = goalList;
    folders = folderList;
    tasks = taskList;
  }

  function listQuery(cursor: string | null): PlannerNoteQuery {
    const listed: PlannerNoteQuery = { limit: PAGE };
    if (searched) listed.q = searched;
    if (scope) {
      listed.target_kind = scope.kind;
      listed.target_id = scope.id;
    }
    if (cursor) listed.cursor = cursor;
    return listed;
  }

  async function load() {
    const ticket = ++loadRequest;
    try {
      const page = await invoke<PlannerNotePage>('planner_list_notes', { query: listQuery(null) });
      if (!active || ticket !== loadRequest) return;
      notes = page.items;
      nextCursor = page.next_cursor;
      loadFailed = false;
      error = '';
    } catch (reason) {
      if (!active || ticket !== loadRequest) return;
      loadFailed = true;
      notes = [];
      nextCursor = null;
      error = '노트를 불러오지 못했습니다. ' + plannerError(reason);
    } finally {
      if (active && ticket === loadRequest) loading = false;
    }
  }

  async function more() {
    if (!nextCursor || loadingMore) return;
    const ticket = loadRequest;
    loadingMore = true;
    try {
      const page = await invoke<PlannerNotePage>('planner_list_notes', { query: listQuery(nextCursor) });
      if (!active || ticket !== loadRequest) return;
      // A note changed meanwhile can come round again on the next page.
      notes = [...notes, ...page.items.filter((item) => !notes.some((note) => note.id === item.id))];
      nextCursor = page.next_cursor;
    } catch (reason) {
      if (active) error = plannerError(reason);
    } finally {
      if (active) loadingMore = false;
    }
  }

  function search(now = false) {
    window.clearTimeout(searchTimer);
    const run = () => {
      const next = query.trim();
      if (next === searched) return;
      searched = next;
      void load();
    };
    if (now) run();
    else searchTimer = window.setTimeout(run, 250);
  }

  function chooseScope(key: string) {
    const target = key ? targetOf(key) : null;
    scope = target;
    feedback = '';
    void load();
  }

  // The list follows a written note: in place, or first while the list is by latest change.
  function place(note: PlannerNote) {
    const rest = notes.filter((item) => item.id !== note.id);
    const index = notes.findIndex((item) => item.id === note.id);
    if (index < 0 || !searched) notes = [note, ...rest];
    else notes = notes.map((item) => item.id === note.id ? note : item);
  }

  function show(note: PlannerNote | null, links: Target[] = []) {
    openId = note?.id ?? '';
    current = note;
    draft = { title: note?.title ?? '', body_md: note?.body_md ?? '' };
    pending = links;
    pendingAllowed = false;
    pick = '';
    editorError = '';
    editorFeedback = '';
    usageOpen = false;
    usage = null;
    usageCursor = null;
    usageError = '';
  }

  // Before the open note is left in the page: a changed one is saved, one without a title is dropped only when confirmed.
  async function leave(): Promise<boolean> {
    if (openId === null || !dirty) return true;
    if (titled) return save();
    try {
      return await confirmAction('제목이 없어 저장할 수 없습니다. 이 노트에 쓴 내용을 버릴까요?', '버리기');
    } catch {
      editorError = '확인 창을 열지 못했습니다. 제목을 쓰고 저장해 주세요.';
      return false;
    }
  }

  async function open(note: PlannerNote) {
    if (busy) return;
    if (openId !== note.id) {
      if (!(await leave())) return;
      show(notes.find((item) => item.id === note.id) ?? note);
    }
    await focus('planner-note-title');
  }

  async function startNew() {
    if (busy || !(await leave())) return;
    feedback = '';
    // A new note in a narrowed list is linked to what the list shows.
    show(null, scope ? [{ kind: scope.kind, id: scope.id, title: scope.title }] : []);
    await focus('planner-note-title');
  }

  // 노트 목록 (below 900 px) and a new note's 버리기.
  async function close() {
    const id = openId;
    if (busy || !(await leave())) return;
    openId = null;
    current = null;
    await focus(id ? 'planner-note-' + id : 'planner-note-new');
  }

  async function discard() {
    if (busy || openId !== '') return;
    if (dirty || pending.length) {
      let confirmed = false;
      try { confirmed = await confirmAction('새 노트에 쓴 내용을 버릴까요?', '버리기'); }
      catch { editorError = '확인 창을 열지 못해 버리지 않았습니다.'; return; }
      if (!confirmed) return;
    }
    openId = null;
    await focus('planner-note-new');
  }

  // The note changed or went away elsewhere: read it again; fields not changed here take the new values.
  async function recover(reason: unknown, stale: string) {
    const code = plannerErrorCode(reason);
    const id = current?.id;
    if (!id || !(isStale(reason) || code === 'not_found')) {
      editorError = plannerError(reason);
      return;
    }
    let fresh: PlannerNote | null = null;
    try {
      fresh = await invoke<PlannerNote>('planner_get_note', { id });
    } catch (failure) {
      if (plannerErrorCode(failure) !== 'not_found') {
        editorError = plannerError(reason);
        return;
      }
    }
    if (!active) return;
    if (!fresh) {
      notes = notes.filter((note) => note.id !== id);
      if (openId === id) {
        openId = null;
        current = null;
      }
      error = MISSING;
      await focus('planner-note-new');
      return;
    }
    const before = saved;
    draft = {
      title: draft.title === before.title ? fresh.title : draft.title,
      body_md: draft.body_md === before.body_md ? fresh.body_md : draft.body_md,
    };
    current = fresh;
    place(fresh);
    // Not the note: a goal, folder or task it was to be linked to is gone.
    if (code === 'not_found') {
      editorError = plannerError(reason);
      await readTargets();
    } else editorError = stale;
    if (usageOpen) void readUsage(false);
  }

  // One write of the open note; the note it answers with, null when refused (the reason shows).
  async function write(action: () => Promise<PlannerNote>, stale = STALE_ACTION): Promise<PlannerNote | null> {
    if (busy) return null;
    busy = true;
    editorError = '';
    editorFeedback = '';
    error = '';
    try {
      const note = await action();
      if (!active) return note;
      current = note;
      openId = note.id;
      place(note);
      if (usageOpen) void readUsage(false);
      return note;
    } catch (reason) {
      if (active) await recover(reason, stale);
      return null;
    } finally {
      busy = false;
    }
  }

  async function save(): Promise<boolean> {
    if (openId === null || busy) return false;
    const title = draft.title.trim();
    if (!title) {
      editorError = '제목을 입력해 주세요.';
      return false;
    }
    const typed = draft.title;
    if (openId === '') {
      const note: PlannerNoteCreate = { title };
      if (draft.body_md) note.body_md = draft.body_md;
      if (pendingAllowed) note.llm_allowed = true;
      if (pending.length) note.links = pending.map((target) => ({ target_kind: target.kind, target_id: target.id }));
      const made = await write(() => invoke<PlannerNote>('planner_create_note', { note }), STALE);
      if (!made) return false;
      if (draft.title === typed) draft.title = made.title;
      pending = [];
      editorFeedback = '노트를 만들었습니다.';
      return true;
    }
    const note = current;
    if (!note || !dirty) return true;
    const patch: { title?: string; body_md?: string } = {};
    if (title !== note.title) patch.title = title;
    if (draft.body_md !== note.body_md) patch.body_md = draft.body_md;
    if (!Object.keys(patch).length) {
      draft.title = note.title;
      return true;
    }
    const written = await write(() => invoke<PlannerNote>('planner_update_note', { id: note.id, patch, expectedVersion: note.version }), STALE);
    if (!written) return false;
    if (draft.title === typed) draft.title = written.title;
    editorFeedback = '노트를 저장했습니다.';
    return true;
  }

  // Leaving the page keeps what was typed: the write goes out without waiting.
  // It reads the state itself: deriveds are already torn down by then.
  function persist() {
    const title = draft.title.trim();
    if (openId === null || !title || busy) return;
    if (openId === '') {
      const note: PlannerNoteCreate = { title, body_md: draft.body_md, llm_allowed: pendingAllowed,
        links: pending.map((target) => ({ target_kind: target.kind, target_id: target.id })) };
      void invoke('planner_create_note', { note }).catch(() => {});
    } else if (current) {
      const patch: { title?: string; body_md?: string } = {};
      if (title !== current.title) patch.title = title;
      if (draft.body_md !== current.body_md) patch.body_md = draft.body_md;
      if (Object.keys(patch).length) void invoke('planner_update_note', { id: current.id, patch, expectedVersion: current.version }).catch(() => {});
    }
  }

  function shortcut(event: KeyboardEvent) {
    if (event.key.toLowerCase() === 's' && (event.metaKey || event.ctrlKey) && !event.altKey && !event.shiftKey) {
      event.preventDefault();
      void save();
    }
  }

  async function remove() {
    const note = current;
    if (!note || busy) return;
    let confirmed = false;
    try { confirmed = await confirmAction("'" + note.title + "' 노트를 삭제할까요? 삭제한 노트는 휴지통에 들어가지 않아 되살릴 수 없습니다.", '삭제'); }
    catch { editorError = '확인 창을 열지 못해 삭제하지 않았습니다.'; return; }
    if (!confirmed || busy) return;
    const index = notes.findIndex((item) => item.id === note.id);
    busy = true;
    editorError = '';
    try {
      await invoke('planner_delete_note', { id: note.id, expectedVersion: note.version });
      if (!active) return;
      notes = notes.filter((item) => item.id !== note.id);
      openId = null;
      current = null;
      feedback = '노트를 삭제했습니다.';
      const neighbour = notes[index] ?? notes[index - 1];
      await focus(neighbour ? 'planner-note-' + neighbour.id : 'planner-note-new');
    } catch (reason) {
      if (active) await recover(reason, STALE_ACTION);
    } finally {
      busy = false;
    }
  }

  async function addLink() {
    const target = pick ? targetOf(pick) : null;
    if (!target || busy) return;
    if (openId === '') {
      pending = [...pending, target];
      pick = '';
      await focus('planner-note-pick');
      return;
    }
    const note = current;
    if (!note) return;
    const linked = await write(() => invoke<PlannerNote>('planner_add_note_link', { id: note.id, link: { target_kind: target.kind, target_id: target.id }, expectedVersion: note.version }));
    if (!linked) return;
    pick = '';
    editorFeedback = kinds[target.kind] + ' ‘' + target.title + '’에 연결했습니다.';
    await focus('planner-note-pick');
  }

  // Focus goes to the next link's 빼기, else the previous, else the picker.
  async function unlinkFocus(keys: string[], index: number) {
    const next = keys[index] ?? keys[index - 1];
    await focus(next ? 'planner-note-unlink-' + next.replace(':', '-') : 'planner-note-pick');
  }

  async function removePending(target: Target) {
    const index = pending.indexOf(target);
    pending = pending.filter((item) => item !== target);
    await unlinkFocus(pending.map((item) => keyOf(item.kind, item.id)), index);
  }

  async function removeLink(link: PlannerNoteLink) {
    const note = current;
    if (!note || busy) return;
    const index = note.links.findIndex((item) => item.id === link.id);
    const unlinked = await write(() => invoke<PlannerNote>('planner_remove_note_link', { id: note.id, linkId: link.id, expectedVersion: note.version }));
    if (!unlinked) return;
    editorFeedback = kinds[link.target_kind] + ' ‘' + linkTitle(link) + '’와 연결을 끊었습니다.';
    await unlinkFocus(unlinked.links.map((item) => keyOf(item.target_kind, item.target_id)), index);
  }

  async function setAllowed(box: HTMLInputElement) {
    const value = box.checked;
    if (openId === '') {
      pendingAllowed = value;
      return;
    }
    const note = current;
    if (!note || busy) {
      box.checked = !value;
      return;
    }
    const written = await write(() => invoke<PlannerNote>('planner_update_note', { id: note.id, patch: { llm_allowed: value }, expectedVersion: note.version }));
    if (written) editorFeedback = value ? '이 노트를 AI에 보낼 수 있게 했습니다.' : '이 노트를 AI에 보내지 않습니다.';
    else box.checked = current?.llm_allowed ?? false;
  }

  async function readUsage(append: boolean) {
    const id = current?.id;
    if (!id) return;
    const request = ++usageRequest;
    usageLoading = true;
    usageError = '';
    try {
      const page = await invoke<PlannerNoteAiUsagePage>('planner_list_note_ai_usage', { id, query: append && usageCursor ? { cursor: usageCursor, limit: 20 } : { limit: 20 } });
      if (!active || request !== usageRequest || current?.id !== id) return;
      usage = append ? [...(usage ?? []), ...page.items] : page.items;
      usageCursor = page.next_cursor;
    } catch (reason) {
      if (active && request === usageRequest) usageError = 'AI 사용 기록을 불러오지 못했습니다. ' + plannerError(reason);
    } finally {
      if (active && request === usageRequest) usageLoading = false;
    }
  }

  function toggleUsage(open: boolean) {
    usageOpen = open;
    if (open && usage === null) void readUsage(false);
  }

  async function promote() {
    const task = scopeTask;
    if (!task || busy || !(await leave())) return;
    busy = true;
    error = '';
    feedback = '';
    try {
      const note = await invoke<PlannerNote>('planner_promote_task_description', { id: task.id, expectedVersion: task.version });
      if (!active) return;
      notes = [note, ...notes.filter((item) => item.id !== note.id)];
      show(note);
      feedback = '할 일의 메모를 노트로 옮겼습니다. 할 일의 메모는 그대로 남습니다.';
      await focus('planner-note-title');
    } catch (reason) {
      if (!active) return;
      const code = plannerErrorCode(reason);
      error = isStale(reason) ? '그사이 다른 곳에서 할 일이 바뀌어 최신 내용을 다시 불러왔습니다. 확인한 뒤 다시 시도해 주세요.' : plannerError(reason);
      // A promoted note may be linked elsewhere now; the task may have changed or gone.
      if (code === 'illegal_transition') void load();
      if (isStale(reason) || code === 'not_found') await readTargets();
    } finally {
      busy = false;
    }
  }
</script>

{#snippet empty()}
  <div class="empty-state notes-empty">
    <span class="empty-icon"><Icon name="notes" size={30} /></span>
    {#if searched}
      <h2>‘{searched}’에 맞는 노트가 없습니다</h2><p>다른 낱말로 찾거나 검색어를 줄여 보세요. 띄어 쓴 검색어는 모두 들어 있는 노트를 찾습니다.</p>
    {:else if scope}
      <h2>이 {kinds[scope.kind]}에 연결한 노트가 없습니다</h2><p>새 노트를 만들면 ‘{scope.title}’에 연결됩니다.</p>
    {:else}
      <h2>아직 노트가 없습니다</h2><p>공부한 내용이나 자료를 노트로 적어 두고 목표·폴더·할 일에 연결하면, 그 항목의 노트로 모아 볼 수 있습니다.</p>
    {/if}
  </div>
{/snippet}

<div class="notes-view" aria-busy={loading || busy} in:fade>
  <div class="notes-toolbar">
    <form class="notes-search" role="search" onsubmit={(event) => { event.preventDefault(); search(true); }}>
      <Icon name="search" size={16} />
      <label class="sr-only" for="planner-note-query">노트 검색</label>
      <input id="planner-note-query" type="search" bind:value={query} maxlength="200" placeholder="제목과 본문에서 검색" autocomplete="off" disabled={!desktop} oninput={() => search()} />
    </form>
    <div class="notes-filter"><label for="planner-note-filter">연결</label>
      <select id="planner-note-filter" value={scopeKey} disabled={!desktop} onchange={(event) => chooseScope(event.currentTarget.value)}>
        <option value="">모든 노트</option>
        {#each filterGroups as group (group.kind)}
          <optgroup label={kinds[group.kind]}>{#each group.items as target (target.id)}<option value={keyOf(target.kind, target.id)}>{target.title}</option>{/each}</optgroup>
        {/each}
      </select>
    </div>
    {#if desktop}
      <span class="notes-actions">
        {#if promotable}<button class="button secondary small" onclick={() => void promote()}>메모를 노트로 옮기기</button>{/if}
        <button id="planner-note-new" class="button small" onclick={() => void startNew()}><Icon name="plus" size={15} />새 노트</button>
      </span>
    {/if}
  </div>
  <p class="archive-feedback notes-feedback" role="status" aria-live="polite">{feedback}</p>
  {#if !desktop}<p class="footnote">데스크톱 앱에서 노트를 만들고 저장할 수 있습니다.</p>{/if}
  {#if error}<p class="archive-error" role="alert">{error}{#if loadFailed}<button class="text-button" onclick={() => { error = ''; loading = true; void load(); }}>다시 시도</button>{/if}</p>{/if}

  {#if desktop}
    <div class="notes-layout" class:open={openId !== null}>
      <section class="note-list-pane" aria-label="노트 목록">
        {#if loading}<p class="loading" role="status">노트를 불러오는 중입니다…</p>
        {:else if notes.length}
          <ul class="note-list" aria-label={scope ? kinds[scope.kind] + ' ‘' + scope.title + '’의 노트' : '노트'}>
            {#each notes as note (note.id)}
              {@const snippet = snippetOf(note)}
              <li><button class="note-item" class:selected={openId === note.id} id={'planner-note-' + note.id} aria-current={openId === note.id ? 'true' : undefined} onclick={() => void open(note)}>
                <span class="note-item-title"><Highlighted text={note.title} query={terms.join(' ')} /></span>
                {#if snippet}<span class="note-item-snippet"><Highlighted text={snippet} query={terms.join(' ')} /></span>{/if}
                <span class="note-item-meta">{shortDate(note.updated_at)}{#if note.links.length}{' · '}연결 {note.links.length}개{/if}{#if note.llm_allowed}{' · '}AI 허용{/if}</span>
              </button></li>
            {/each}
          </ul>
          {#if nextCursor}<button class="text-button notes-more" disabled={loadingMore} onclick={() => void more()}>{loadingMore ? '불러오는 중…' : '노트 더 보기'}</button>{/if}
        {:else if !loadFailed}{@render empty()}{/if}
      </section>

      {#if openId !== null}
        <section class="note-editor" aria-label={openId === '' ? '새 노트' : '노트 편집'}>
          <div class="note-editor-head">
            {#if phone}<button class="note-back-icon" aria-label="노트 목록" onclick={() => void close()}><Icon name="back" size={22} /></button>
            {:else}<button class="text-button note-back" onclick={() => void close()}><Icon name="arrow" size={14} />노트 목록</button>{/if}
            <span class="note-state">{#if dirty}저장하지 않은 변경{:else if current}{'저장됨 · ' + instantLabel(current.updated_at, zone, clock.format)}{:else}새 노트{/if}</span>
            <span class="note-editor-actions">
              {#if openId === ''}<button class="button secondary small" onclick={() => void discard()}>버리기</button>
              {:else}<button class="text-button danger" onclick={() => void remove()}>삭제</button>{/if}
              <button class="button small" aria-disabled={!dirty} onclick={() => void save()}>저장</button>
            </span>
          </div>
          <label class="sr-only" for="planner-note-title">제목</label>
          <input id="planner-note-title" class="note-title" bind:value={draft.title} maxlength="200" placeholder="제목" autocomplete="off" onkeydown={shortcut} />
          <label class="sr-only" for="planner-note-body">본문</label>
          <textarea id="planner-note-body" class="note-body" bind:value={draft.body_md} placeholder="내용을 적어 주세요. Markdown으로 적어도 글 그대로 보입니다." onkeydown={shortcut}></textarea>
          {#if editorError}<p class="archive-error" role="alert">{editorError}</p>{/if}
          <p class="archive-feedback note-feedback" role="status" aria-live="polite">{editorFeedback}</p>
          {#if sourceTask !== null || current?.source === 'task_description'}
            <p class="footnote">{sourceTask ? '‘' + sourceTask + '’ 할 일의' : '할 일의'} 메모를 옮긴 노트입니다. 할 일의 메모와는 따로 고칩니다.</p>
          {/if}

          <div class="note-part" role="group" aria-labelledby="planner-note-links">
            <span class="note-part-title" id="planner-note-links">연결</span>
            {#if openId === '' ? pending.length : current?.links.length}
              <ul class="note-links">
                {#if openId === ''}
                  {#each pending as target (keyOf(target.kind, target.id))}
                    <li class="note-link"><span class="note-link-kind">{kinds[target.kind]}</span><span class="note-link-title">{target.title}</span>
                      <button class="text-button" id={'planner-note-unlink-' + target.kind + '-' + target.id} aria-label={kinds[target.kind] + ' ' + target.title + ' 연결 빼기'} onclick={() => void removePending(target)}>빼기</button></li>
                  {/each}
                {:else}
                  {#each current?.links ?? [] as link (link.id)}
                    <li class="note-link" class:gone={link.title === null && link.target_kind !== 'project'}><span class="note-link-kind">{kinds[link.target_kind]}</span><span class="note-link-title">{linkTitle(link)}</span>
                      <button class="text-button" id={'planner-note-unlink-' + link.target_kind + '-' + link.target_id} aria-label={kinds[link.target_kind] + ' ' + linkTitle(link) + ' 연결 빼기'} onclick={() => void removeLink(link)}>빼기</button></li>
                  {/each}
                {/if}
              </ul>
            {:else}<p class="muted note-none">연결한 목표·폴더·할 일이 없습니다.</p>{/if}
            {#if targets.length}
              <div class="note-pick">
                <label class="sr-only" for="planner-note-pick">연결할 항목</label>
                <select id="planner-note-pick" bind:value={pick}>
                  <option value="">연결할 목표·폴더·할 일 고르기</option>
                  {#each pickGroups as group (group.kind)}
                    <optgroup label={kinds[group.kind]}>{#each group.items as target (target.id)}<option value={keyOf(target.kind, target.id)}>{target.title}</option>{/each}</optgroup>
                  {/each}
                </select>
                <button class="button secondary small" onclick={() => void addLink()}>연결</button>
              </div>
            {/if}
          </div>

          <div class="note-part">
            <label class="note-allow"><input type="checkbox" checked={allowed} onchange={(event) => void setAllowed(event.currentTarget)} />AI에 보내도 됨</label>
            <Hint label="AI에 보내도 됨">켜 두면 이 노트를 연결한 목표의 계획을 세울 때 AI 도우미가 이 노트를 근거로 함께 보낼 수 있습니다. 꺼 두면 보내지 않습니다. 처음에는 꺼져 있습니다.</Hint>
          </div>
          {#if openId !== ''}
            <details class="note-usage" open={usageOpen} ontoggle={(event) => toggleUsage(event.currentTarget.open)}>
              <summary>AI 사용 기록</summary>
              {#if usageError}<p class="archive-error" role="alert">{usageError}</p>{/if}
              {#if usage?.length}
                <ul class="usage-list" aria-label="AI 사용 기록">
                  {#each usage as item (item.id)}
                    <li class="usage-item">
                      <span class="usage-title">{item.purpose === 'decomposition' ? '계획 세우기 단계 나누기' : item.purpose} · {usageStates[item.status]}</span>
                      <span class="usage-meta">{instantLabel(item.created_at, zone, clock.format)} · {item.provider} · {item.model} · {sizeLabel(item.sent_bytes)}{#if item.stale}{' · '}그 뒤 노트가 바뀜{/if}</span>
                    </li>
                  {/each}
                </ul>
                {#if usageCursor}<button class="text-button" disabled={usageLoading} onclick={() => void readUsage(true)}>기록 더 보기</button>{/if}
              {:else if usageLoading}<p class="loading" role="status">AI 사용 기록을 불러오는 중입니다…</p>
              {:else if usage}<p class="muted">이 노트를 AI에 보낸 적이 없습니다.</p>{/if}
              <p class="footnote">보낸 글은 저장하지 않고 보낸 때와 크기만 남깁니다.</p>
            </details>
          {/if}
        </section>
      {:else}
        <p class="note-editor-empty muted">노트를 고르거나 새 노트를 만들어 주세요.</p>
      {/if}
    </div>
  {/if}
</div>

<style>
  .notes-view { display: grid; gap: 10px; max-width: 1120px; }
  .notes-toolbar { display: flex; flex-wrap: wrap; align-items: flex-end; gap: 8px 12px; }
  .notes-search { flex: 1 1 240px; display: flex; align-items: center; gap: 8px; height: 30px; padding: 0 10px; border: 1px solid var(--line-strong); border-radius: 6px; background: var(--field); color: var(--secondary); }
  .notes-search:focus-within { border-color: var(--accent); }
  .notes-search input { flex: 1; min-width: 0; border: 0; outline: none; background: transparent; font: inherit; font-size: 13px; color: var(--text); }
  .notes-search input::placeholder { color: var(--muted); }
  .notes-filter { display: grid; gap: 4px; font-size: 11px; color: var(--secondary); }
  .notes-filter select { min-width: 140px; max-width: 260px; font-size: 12px; }
  .notes-actions { display: flex; gap: 6px; margin-left: auto; }
  .notes-feedback { margin: 0; }
  .notes-layout { display: grid; grid-template-columns: minmax(220px, 300px) minmax(0, 1fr); gap: 20px; align-items: start; }
  .note-list-pane { display: grid; gap: 6px; min-width: 0; }
  .note-list { display: grid; gap: 2px; margin: 0; padding: 0; list-style: none; }
  .note-item { width: 100%; display: grid; gap: 2px; padding: 8px 10px; border: 0; border-radius: 6px; background: transparent; color: var(--text); text-align: left; font: inherit; cursor: pointer; }
  .note-item:hover { background: var(--hover); }
  .note-item.selected { background: var(--soft); }
  .note-item-title { overflow: hidden; font-size: 14px; font-weight: 550; line-height: 1.45; text-overflow: ellipsis; white-space: nowrap; }
  .note-item-snippet { display: -webkit-box; overflow: hidden; font-size: 12px; color: var(--secondary); overflow-wrap: anywhere; -webkit-line-clamp: 2; line-clamp: 2; -webkit-box-orient: vertical; }
  .note-item-meta { font-size: 12px; color: var(--muted); font-variant-numeric: tabular-nums; }
  .notes-more { justify-self: start; }
  .notes-empty { min-height: 0; padding: 40px 16px 32px; }
  .note-editor-empty { padding: 40px 16px; text-align: center; }
  .note-editor { display: grid; gap: 10px; min-width: 0; padding: 14px 16px 16px; border: 1px solid var(--line); border-radius: 10px; background: var(--surface); }
  .note-editor-head { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 10px; }
  .note-back { display: none; align-items: center; gap: 4px; }
  .note-back :global(svg) { transform: scaleX(-1); }
  .note-state { font-size: 12px; color: var(--muted); font-variant-numeric: tabular-nums; }
  .note-editor-actions { display: flex; gap: 6px; margin-left: auto; }
  .note-editor-actions .button[aria-disabled='true'] { opacity: .5; cursor: default; }
  .note-title { width: 100%; min-width: 0; padding: 4px 2px 6px; border: 0; border-bottom: 1px solid var(--line); outline: none; background: transparent; font: inherit; font-size: 17px; font-weight: 650; color: var(--text); }
  .note-title:focus-visible { border-bottom-color: var(--accent); }
  .note-body { width: 100%; min-width: 0; min-height: 280px; max-height: none; padding: 8px 10px; border: 1px solid var(--line-strong); border-radius: 6px; background: var(--field); font: inherit; font-size: 13px; line-height: 1.6; color: var(--text); resize: vertical; overflow-wrap: anywhere; }
  .note-body:focus-visible { outline: 2px solid var(--accent); outline-offset: -1px; }
  .note-feedback { margin: 0; min-height: 0; }
  .note-feedback:empty { display: none; }
  .note-part { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 8px; }
  .note-part-title { width: 100%; font-size: 12px; font-weight: 600; color: var(--secondary); }
  .note-links { display: flex; flex-wrap: wrap; gap: 4px 6px; margin: 0; padding: 0; list-style: none; }
  .note-link { display: inline-flex; align-items: center; gap: 6px; max-width: 100%; min-width: 0; padding: 1px 4px 1px 10px; border: 1px solid var(--line-strong); border-radius: 13px; font-size: 12px; }
  .note-link-kind { color: var(--secondary); white-space: nowrap; }
  .note-link-title { min-width: 0; overflow-wrap: anywhere; }
  .note-link.gone .note-link-title { color: var(--muted); font-style: italic; }
  .note-none { margin: 0; font-size: 12px; }
  .note-pick { display: flex; flex-wrap: wrap; gap: 6px; align-items: center; width: 100%; }
  .note-pick select { flex: 1 1 220px; min-width: 0; max-width: 420px; font-size: 12px; }
  .note-allow { display: inline-flex; align-items: center; gap: 6px; font-size: 13px; }
  .note-allow input { accent-color: var(--accent); }
  .note-usage summary { width: fit-content; padding: 2px 0; font-size: 13px; color: var(--secondary); cursor: pointer; }
  .note-usage summary:hover { color: var(--text); }
  .usage-list { display: grid; gap: 6px; margin: 8px 0 0; padding: 0; list-style: none; }
  .usage-item { display: grid; gap: 1px; }
  .usage-title { font-size: 13px; }
  .usage-meta { font-size: 12px; color: var(--secondary); font-variant-numeric: tabular-nums; overflow-wrap: anywhere; }
  .note-usage .footnote { margin: 6px 0 0; }
  @media (max-width: 900px) {
    .notes-layout { grid-template-columns: minmax(0, 1fr); }
    .notes-layout.open .note-list-pane, .note-editor-empty { display: none; }
    .note-back { display: inline-flex; }
  }
  /* The phone (PHASE6-PLAN §2.1): the list and the open note take turns at any width, the note
     returning to the list from the ‹ of its head, which stays at the top while the note scrolls so
     저장 is always at hand (there is no ⌘S). Text two steps up, controls a thumb's size. */
  /* The page's one column takes the phone's width, not its widest content's (the search field, a narrow phone). */
  :global(:root[data-form=phone]) .notes-view { grid-template-columns: minmax(0, 1fr); }
  :global(:root[data-form=phone]) .notes-layout { grid-template-columns: minmax(0, 1fr); }
  :global(:root[data-form=phone]) .notes-layout.open .note-list-pane, :global(:root[data-form=phone]) .note-editor-empty { display: none; }
  :global(:root[data-form=phone]) .notes-toolbar { align-items: flex-end; gap: 8px; }
  :global(:root[data-form=phone]) .notes-search { flex: 1 1 100%; min-width: 0; height: 44px; }
  /* The field fills the whole 44 px box, so a tap on its edge or the icon still puts the focus in it (Z5). */
  :global(:root[data-form=phone]) .notes-search { position: relative; padding: 0; }
  :global(:root[data-form=phone]) .notes-search > :global(svg) { position: absolute; left: 12px; top: 50%; transform: translateY(-50%); pointer-events: none; }
  :global(:root[data-form=phone]) .notes-search input { align-self: stretch; width: 100%; min-width: 0; height: 100%; padding: 0 12px 0 36px; font-size: 16px; }
  :global(:root[data-form=phone]) .notes-filter { flex: 1 1 140px; min-width: 0; font-size: 13px; }
  :global(:root[data-form=phone]) .notes-filter select { width: 100%; min-width: 0; max-width: none; min-height: 44px; font-size: 15px; }
  :global(:root[data-form=phone]) .notes-actions { flex-wrap: wrap; justify-content: flex-end; }
  :global(:root[data-form=phone]) .notes-actions .button { min-height: 44px; }
  :global(:root[data-form=phone]) .archive-error .text-button { min-height: 44px; }
  :global(:root[data-form=phone]) .note-item { min-height: 52px; gap: 3px; padding: 10px 12px; }
  :global(:root[data-form=phone]) .note-item:not(.selected):hover { background: transparent; }
  :global(:root[data-form=phone]) .note-item-title { font-size: 16px; }
  :global(:root[data-form=phone]) .note-item-snippet { font-size: 14px; }
  :global(:root[data-form=phone]) .note-item-meta { font-size: 13px; }
  :global(:root[data-form=phone]) .notes-more { min-height: 44px; }
  :global(:root[data-form=phone]) .note-editor { gap: 12px; padding: 0 12px 16px; }
  :global(:root[data-form=phone]) .note-editor-head { position: sticky; z-index: 2; top: var(--safe-top); flex-wrap: nowrap; gap: 4px 8px; margin: 0 -12px; padding: 4px 12px; border-bottom: 1px solid var(--line); border-radius: 10px 10px 0 0; background: var(--surface); }
  :global(:root[data-form=phone]) .note-back-icon { flex: none; display: grid; place-items: center; width: 44px; height: 44px; margin-left: -8px; border: 0; border-radius: 22px; background: transparent; color: var(--accent); }
  :global(:root[data-form=phone]) .note-state { flex: 1 1 0; min-width: 0; font-size: 13px; overflow-wrap: anywhere; }
  :global(:root[data-form=phone]) .note-editor-actions { flex: none; gap: 4px; }
  :global(:root[data-form=phone]) .note-editor-actions :is(.button, .text-button) { min-height: 44px; }
  :global(:root[data-form=phone]) .note-editor-actions .text-button { padding-inline: 12px; }
  :global(:root[data-form=phone]) .note-title { padding: 8px 2px; font-size: 20px; }
  :global(:root[data-form=phone]) .note-body { min-height: 45vh; padding: 10px 12px; font-size: 16px; }
  :global(:root[data-form=phone]) .note-part-title { font-size: 14px; }
  :global(:root[data-form=phone]) .note-link { min-height: 44px; padding: 0 2px 0 14px; border-radius: 22px; font-size: 14px; }
  :global(:root[data-form=phone]) .note-link .text-button { min-height: 44px; padding-inline: 10px; }
  :global(:root[data-form=phone]) .note-none { font-size: 14px; }
  :global(:root[data-form=phone]) .note-pick select { flex: 1 1 0; max-width: none; min-height: 44px; font-size: 15px; }
  :global(:root[data-form=phone]) .note-pick .button { min-height: 44px; }
  :global(:root[data-form=phone]) .note-allow { min-height: 44px; gap: 10px; font-size: 15px; }
  :global(:root[data-form=phone]) .note-allow input { width: 20px; height: 20px; margin: 0; }
  :global(:root[data-form=phone]) .note-usage summary { display: flex; align-items: center; min-height: 44px; padding: 0; font-size: 15px; }
  :global(:root[data-form=phone]) .usage-title { font-size: 15px; }
  :global(:root[data-form=phone]) .usage-meta { font-size: 13px; }
  :global(:root[data-form=phone]) .note-usage .text-button { min-height: 44px; }
</style>
