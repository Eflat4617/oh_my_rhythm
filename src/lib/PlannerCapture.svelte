<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { AssistantStatus, PlannerCommitment, PlannerCommitmentCapture, PlannerCommitmentCreate, PlannerCommitmentDraft, PlannerCommitmentDraftNote, PlannerTask, PlannerTaskCapture, PlannerTaskCreate, PlannerTaskDraft, PlannerTaskDraftNote } from './types';
  import { blockedLine } from './assistant';
  import { clock } from './clock.svelte';
  import { addDays, blockTime, clockOf, dayLabel, instantLabel, minutesOf, plannerError, plannerErrorCode, repeatLabel, zonedInstant, zonedParts, type CommitmentOutcome } from './planner';
  import AssistantConsentDialog from './AssistantConsentDialog.svelte';
  import CommitmentDialog from './CommitmentDialog.svelte';
  import Icon from './Icon.svelte';
  import { backLayer } from './back';
  import { slide } from './motion';
  import { isAndroid } from './platform';

  // 말로 적기 (PHASE3-PLAN §2.4, SERVER-SPEC §3.17 and §7.14): the person writes
  // what they have to do (할 일) or where they have to be (약속) in their own
  // words, the AI 도우미 reads the note into drafts, and only the drafts they
  // pick are added, with the ordinary create commands (DECISIONS D31: a draft
  // is a suggestion until then). A draft is picked unless it cannot be added as
  // it is (an appointment without a time); its notes say what the AI assumed,
  // and a start read as 오전 from a bare 7–11 o'clock can be switched to 오후.
  // 고치기 opens the ordinary form with the draft filled in: the 할 일 form of
  // the page (`onedit`), or the 약속 dialog, which also asks for the time a
  // note did not give. Without the AI 도우미 ready the panel says why, with the
  // way to fix it (the consent dialog right here, or 설정 › AI 도우미), and the
  // page's own add stays the way on. 취소, closing the panel and leaving the
  // page stop a read; a stopped read's answer is dropped.
  // For a timetable (설정 › 학기, PHASE4-PLAN §2.2) the note is a pasted
  // timetable read as appointments, and the weekly drafts go to the page's
  // table (`ontimetable`) instead of being added: the timetable's own save
  // stores them. The drafts it could not take are listed with why.
  let { kind, zone, folder = '', destination = '', locked = false, onadded, onedit, ontimetable, onassistant, onclose }: {
    kind: 'tasks' | 'commitments' | 'timetable';
    // The planner's zone: how dues and times read.
    zone: string;
    // Tasks: the folder new ones go to; '' for the Inbox.
    folder?: string;
    // Tasks: where they went, for the status line ("‘과제’ 폴더에"), when it is not the folder shown.
    destination?: string;
    // The page has a form open: nothing here acts until it closes.
    locked?: boolean;
    // After drafts were added: the page reads again.
    onadded: () => void;
    // Tasks: opens the page's form with the draft; `done` says whether the task was added once the form closed, and takes the focus.
    onedit?: (draft: PlannerTaskDraft, done: (added: boolean) => void) => void;
    // Timetable: puts the weekly drafts in the table, and says which drafts it left out and why.
    ontimetable?: (drafts: PlannerCommitmentDraft[]) => { added: number; skipped: { title: string; reason: string }[] };
    // Opens 설정 › AI 도우미.
    onassistant: () => void;
    onclose: () => void;
  } = $props();

  type Draft = PlannerTaskDraft | PlannerCommitmentDraft;
  interface Row {
    key: string;
    // As read, and as 오후로 바꾸기 has it now.
    read: Draft;
    draft: Draft;
    switched: boolean;
    picked: boolean;
    state: 'idle' | 'adding' | 'added';
    error: string;
  }

  const MAX = 500;
  let noun = $derived(kind === 'tasks' ? '할 일' : kind === 'timetable' ? '수업' : '약속');
  // "할 일로", "약속으로", "수업으로".
  let nounAs = $derived(kind === 'tasks' ? '할 일로' : kind === 'timetable' ? '수업으로' : '약속으로');
  let manual = $derived(kind === 'tasks' ? '할 일 추가로 직접 적을 수 있습니다.' : kind === 'timetable' ? '수업 추가로 직접 넣을 수 있습니다.' : '약속 추가로 직접 적을 수 있습니다.');
  const taskNotes: Record<PlannerTaskDraftNote, string> = {
    date_assumed: '날짜는 가장 가까운 날로 짐작함',
    meridiem_assumed: '오전으로 읽음',
    due_dropped: '마감 날짜를 쓸 수 없어 뺌',
  };
  // The weekly repeat is said by the repeat words beside the time.
  const commitmentNotes: Record<Exclude<PlannerCommitmentDraftNote, 'repeats_weekly'>, string> = {
    duration_defaulted: '끝 시각은 1시간 뒤로 잡음',
    date_assumed: '날짜는 가장 가까운 날로 짐작함',
    meridiem_assumed: '오전으로 읽음',
  };

  let status = $state<AssistantStatus | null>(null);
  let statusFailed = $state(false);
  let text = $state('');
  let reading = $state(false);
  let elapsed = $state(0);
  let error = $state('');
  // What the last failure lets the panel offer: the settings for a budget used up.
  let budget = $state(false);
  let feedback = $state('');
  let rows = $state<Row[]>([]);
  let leftover = $state('');
  // Timetable: the drafts the table did not take, with why.
  let skipped = $state<{ title: string; reason: string }[]>([]);
  let shown = $state(false);
  let adding = $state(false);
  // The consent dialog, with the status it opened on.
  let consent = $state<AssistantStatus | null>(null);
  // The 약속 dialog a draft opened.
  let dialog = $state<{ row: string; draft: PlannerCommitmentDraft } | null>(null);
  // A draft the page's form holds (tasks).
  let editingRow = $state<string | null>(null);
  let field = $state<HTMLTextAreaElement>();
  let heading = $state<HTMLHeadingElement>();
  // The read in flight, by the id it was sent with; '' when none. A read whose id is no longer this one was stopped.
  let request = '';
  let reads = 0;
  let timer: number | undefined;
  let active = true;

  let ready = $derived(Boolean(status?.ready));
  let idle = $derived(rows.filter((row) => row.state !== 'added'));
  let picked = $derived(rows.filter((row) => row.picked && row.state === 'idle' && addable(row)));
  let quiet = $derived(locked || adding || reading || editingRow !== null || dialog !== null);
  let length = $derived([...text].length);

  const id = (part: string) => `planner-capture-${kind}-${part}`;
  const asTask = (draft: Draft) => draft as PlannerTaskDraft;
  const asCommitment = (draft: Draft) => draft as PlannerCommitmentDraft;

  // On the phone the card stays in place above the list (its 고치기 opens the page's own form, which a
  // modal sheet would make inert), and the back button closes it as 닫기 does (lib/back.ts).
  onMount(() => isAndroid ? backLayer(() => void close()) : undefined);

  onMount(() => {
    void loadStatus(true);
    return () => {
      active = false;
      stopTimer();
      // Leaving the page stops the read: nobody waits for it any more.
      const running = request;
      request = '';
      if (running) void invoke('planner_cancel_parse', { requestId: running }).catch(() => {});
    };
  });

  async function loadStatus(first = false) {
    statusFailed = false;
    try {
      const next = await invoke<AssistantStatus>('assistant_status');
      if (!active) return;
      status = next;
    } catch {
      if (active) statusFailed = true;
    }
    if (first && active) {
      await tick();
      (field ?? document.getElementById(id('guide')))?.focus();
    }
  }

  function addable(row: Row): boolean {
    return kind === 'tasks' || asCommitment(row.draft).start_at !== null;
  }

  function stopTimer() {
    if (timer !== undefined) window.clearInterval(timer);
    timer = undefined;
  }

  async function read() {
    const note = text.trim();
    if (reading || quiet || !ready || !note) return;
    const current = crypto.randomUUID();
    const command = kind === 'tasks' ? 'planner_parse_tasks' : 'planner_parse_commitments';
    skipped = [];
    request = current;
    reading = true;
    error = '';
    budget = false;
    feedback = '';
    elapsed = 0;
    stopTimer();
    timer = window.setInterval(() => { elapsed += 1; }, 1_000);
    // The 읽기 button gives way to 취소: focus goes with it.
    const fromButton = document.activeElement?.id === id('read');
    if (fromButton) void tick().then(() => document.getElementById(id('cancel'))?.focus());
    try {
      const result = await invoke<PlannerTaskCapture | PlannerCommitmentCapture>(command, { capture: { text: note }, requestId: current });
      if (!active || request !== current) return;
      reads += 1;
      if (kind === 'timetable') {
        const taken = ontimetable?.(result.drafts as PlannerCommitmentDraft[]) ?? { added: 0, skipped: [] };
        rows = [];
        skipped = taken.skipped;
        leftover = result.leftover;
        shown = skipped.length > 0 || Boolean(leftover);
        feedback = taken.added
          ? `수업 ${taken.added}개를 시간표에 넣었습니다. 확인한 뒤 시간표를 저장해 주세요.`
          : result.drafts.length ? '시간표에 넣을 매주 수업을 찾지 못했습니다.' : `${nounAs} 읽을 부분을 찾지 못했습니다.`;
        // Everything went to the table: the note has done its work.
        if (taken.added && !shown) text = '';
        finish(current);
        await tick();
        if (shown) heading?.focus();
        else if (fromButton || !document.activeElement || document.activeElement === document.body) field?.focus();
        return;
      }
      rows = (result.drafts as Draft[]).map((draft, index) => {
        const row: Row = { key: `${reads}-${index}`, read: draft, draft: { ...draft }, switched: false, picked: false, state: 'idle', error: '' };
        row.picked = addable(row);
        return row;
      });
      leftover = result.leftover;
      // Nothing read and nothing left over: the status line says it all.
      shown = rows.length > 0 || Boolean(leftover);
      feedback = result.drafts.length
        ? `${noun} ${result.drafts.length}개를 읽었습니다. 추가할 초안을 고른 뒤 추가해 주세요.`
        : `${nounAs} 읽을 부분을 찾지 못했습니다.`;
      finish(current);
      await tick();
      if (rows.length) heading?.focus();
      else if (fromButton || !document.activeElement || document.activeElement === document.body) field?.focus();
    } catch (reason) {
      if (!active || request !== current) return;
      finish(current);
      const code = plannerErrorCode(reason);
      error = plannerError(reason);
      budget = code === 'budget_exceeded';
      // The AI 도우미 may have changed meanwhile: the guidance follows it.
      if (code === 'llm_unavailable' || code === 'forbidden') {
        await loadStatus();
        if (active && status && !status.ready) error = '';
      }
      await tick();
      // The note, or the guidance that took its place.
      if (fromButton || !document.activeElement || document.activeElement === document.body) (field ?? document.getElementById(id('guide')))?.focus();
    }
  }

  function finish(current: string) {
    if (request !== current) return;
    request = '';
    reading = false;
    stopTimer();
  }

  // 취소: the read stops and its answer, whatever it is, is dropped. The note stays.
  async function cancel() {
    const running = request;
    if (!running) return;
    finish(running);
    feedback = '읽기를 취소했습니다. 메모는 그대로 있습니다.';
    await tick();
    field?.focus();
    try { await invoke('planner_cancel_parse', { requestId: running }); }
    catch { /* The read ends on its own; its answer is dropped either way. */ }
  }

  async function close() {
    if (request) await cancel();
    onclose();
  }

  // Enter reads; Shift+Enter is a new line; an Enter that ends a Hangul composition is not a read.
  function keydown(event: KeyboardEvent) {
    if (event.key !== 'Enter' || event.shiftKey || event.isComposing || event.keyCode === 229) return;
    event.preventDefault();
    void read();
  }

  // Half a day later (or back) on the wall clock of `tz`.
  function halfDay(instant: string, tz: string, later: boolean): string {
    const { date, time } = zonedParts(Date.parse(instant), tz);
    const minutes = minutesOf(time) + (later ? 720 : -720);
    const day = minutes >= 1440 ? addDays(date, 1) : minutes < 0 ? addDays(date, -1) : date;
    return zonedInstant(day, clockOf(((minutes % 1440) + 1440) % 1440), tz);
  }

  // 오후로 바꾸기 and back: the start moves 12 hours on the wall clock, an appointment's end keeps its length.
  function switchMeridiem(row: Row) {
    if (row.state !== 'idle' || quiet) return;
    row.switched = !row.switched;
    if (!row.switched) row.draft = { ...row.read };
    else if (kind === 'tasks') {
      const draft = asTask(row.read);
      if (draft.due_at) row.draft = { ...draft, due_at: halfDay(draft.due_at, zone, true) };
    } else {
      const draft = asCommitment(row.read);
      if (draft.start_at && draft.end_at) {
        const start = halfDay(draft.start_at, draft.time_zone, true);
        const end = new Date(Date.parse(start) + Date.parse(draft.end_at) - Date.parse(draft.start_at)).toISOString();
        row.draft = { ...draft, start_at: start, end_at: end, date: zonedParts(Date.parse(start), draft.time_zone).date };
      }
    }
    feedback = `‘${row.draft.title}’ 시각을 ${row.switched ? '오후로 바꿨습니다' : '오전으로 되돌렸습니다'}: ${whenText(row.draft)}`;
  }

  function whenText(draft: Draft): string {
    if (kind === 'tasks') {
      const task = asTask(draft);
      if (task.due_at) return `마감 ${instantLabel(task.due_at, zone, clock.format)}`;
      return task.due_date ? `마감 ${dayLabel(task.due_date)}` : '마감 없음';
    }
    const commitment = asCommitment(draft);
    if (!commitment.start_at || !commitment.end_at) return `${dayLabel(commitment.date)} · 시각 없음`;
    const time = blockTime(commitment.start_at, commitment.end_at, commitment.time_zone, clock.format);
    return `${dayLabel(time.date)} ${time.time}`;
  }

  function repeatText(draft: Draft): string {
    if (kind === 'tasks') return '';
    const commitment = asCommitment(draft);
    return repeatLabel(commitment.rrule, commitment.date);
  }

  // What the AI assumed, in words; 오전으로 읽음 has its own chip with the switch.
  function chips(row: Row): string[] {
    if (kind === 'tasks') return asTask(row.read).notes.filter((note) => note !== 'meridiem_assumed').map((note) => taskNotes[note]);
    return asCommitment(row.read).notes.flatMap((note) => note === 'repeats_weekly' || note === 'meridiem_assumed' ? [] : [commitmentNotes[note]]);
  }

  function guessedAm(row: Row): boolean {
    const draft = row.read;
    if (!(draft.notes as string[]).includes('meridiem_assumed')) return false;
    return kind === 'tasks' ? asTask(draft).due_at !== null : asCommitment(draft).start_at !== null;
  }

  function taskInput(draft: PlannerTaskDraft): PlannerTaskCreate {
    const task: PlannerTaskCreate = { title: draft.title };
    if (draft.due_at) task.due_at = draft.due_at;
    else if (draft.due_date) task.due_date = draft.due_date;
    if (folder) task.project_id = folder;
    return task;
  }

  function commitmentInput(draft: PlannerCommitmentDraft): PlannerCommitmentCreate {
    const commitment: PlannerCommitmentCreate = { title: draft.title, start_at: draft.start_at!, end_at: draft.end_at!, time_zone: draft.time_zone };
    if (draft.rrule) commitment.rrule = draft.rrule;
    return commitment;
  }

  function addedLine(titles: string[]): string {
    const where = kind === 'tasks' && destination ? ` ${destination}` : '';
    return titles.length === 1 ? `‘${titles[0]}’ ${noun}을${where} 추가했습니다.` : `${noun} ${titles.length}개를${where} 추가했습니다.`;
  }

  // The picked drafts, one after another; one refused keeps its row with the reason.
  async function add() {
    if (quiet || !picked.length) return;
    const targets = [...picked];
    adding = true;
    error = '';
    feedback = '';
    const titles: string[] = [];
    for (const row of targets) {
      row.state = 'adding';
      row.error = '';
      try {
        if (kind === 'tasks') await invoke<PlannerTask>('planner_create_task', { task: taskInput(asTask(row.draft)) });
        else await invoke<PlannerCommitment>('planner_create_commitment', { commitment: commitmentInput(asCommitment(row.draft)) });
        row.state = 'added';
        row.picked = false;
        titles.push(row.draft.title);
      } catch (reason) {
        row.state = 'idle';
        row.error = plannerError(reason);
        // The planner went off: the rest would be refused the same way.
        if (plannerErrorCode(reason) === 'forbidden') break;
      }
    }
    adding = false;
    if (!active) return;
    if (titles.length) {
      feedback = addedLine(titles);
      onadded();
    }
    // Every draft is in: the note has done its work.
    if (rows.every((row) => row.state === 'added')) text = '';
    await tick();
    // The add button leaves once every draft is in.
    if (!document.activeElement || document.activeElement === document.body) heading?.focus();
  }

  // 고치기 / 시각 정하기: the draft in the ordinary form or dialog; added from there, its row says so.
  function edit(row: Row) {
    if (quiet || row.state !== 'idle') return;
    error = '';
    feedback = '';
    if (kind === 'commitments') {
      dialog = { row: row.key, draft: { ...asCommitment(row.draft) } };
      return;
    }
    if (!onedit) return;
    editingRow = row.key;
    onedit({ ...asTask(row.draft) }, (added) => {
      const target = rows.find((item) => item.key === row.key);
      if (added && target) {
        target.state = 'added';
        target.picked = false;
        target.error = '';
        if (rows.every((item) => item.state === 'added')) text = '';
      }
      editingRow = null;
      // Added, its row has no 고치기 any more.
      void tick().then(() => (added ? heading : document.getElementById(id(`edit-${row.key}`)))?.focus());
    });
  }

  async function dialogClosed(outcome: CommitmentOutcome | null) {
    const open = dialog;
    dialog = null;
    if (!open || !outcome) return;
    const target = rows.find((item) => item.key === open.row);
    if (outcome.feedback && target) {
      target.state = 'added';
      target.picked = false;
      target.error = '';
      feedback = `‘${target.draft.title}’ 약속을 추가했습니다.`;
      if (rows.every((item) => item.state === 'added')) text = '';
      onadded();
    } else if (outcome.error) error = outcome.error;
    await tick();
    if (!document.activeElement || document.activeElement === document.body) heading?.focus();
  }

  function askConsent() {
    if (status && !quiet) consent = status;
  }

  async function consentClosed(outcome: { status?: AssistantStatus; error?: string } | null) {
    consent = null;
    if (outcome?.status) status = outcome.status;
    if (outcome?.error) {
      error = outcome.error;
      await loadStatus();
    }
    await tick();
    if (status?.ready) field?.focus();
  }
</script>

<section class="capture" id={id('panel')} aria-labelledby={id('title')} aria-busy={reading || adding} transition:slide>
  <div class="capture-head">
    <h2 class="settings-group-title" id={id('title')}>{kind === 'timetable' ? '글로 붙여 넣기' : '말로 적기'}</h2>
    <button type="button" class="text-button" id={id('close')} onclick={() => void close()}>닫기</button>
  </div>
  <p class="capture-lede">{kind === 'tasks'
    ? '해야 할 일을 평소 말로 적으면 AI 도우미가 할 일 초안으로 읽습니다.'
    : kind === 'timetable' ? '시간표를 글로 붙여 넣으면 AI 도우미가 매주 듣는 수업으로 읽어 아래 표에 넣습니다.'
    : '언제 어디에 가야 하는지 평소 말로 적으면 AI 도우미가 약속 초안으로 읽습니다.'}</p>

  {#if status === null && !statusFailed}
    <p class="loading" role="status">AI 도우미 상태를 확인하는 중입니다…</p>
  {:else if statusFailed || !status}
    <div class="capture-guide" id={id('guide')} tabindex="-1">
      <p>AI 도우미 상태를 읽지 못했습니다. {manual}</p>
      <div class="capture-actions"><button type="button" class="button secondary small" onclick={() => void loadStatus()}>다시 확인</button></div>
    </div>
  {:else if !status.ready && status.blocked}
    {@const blocked = status.blocked}
    <div class="capture-guide" id={id('guide')} tabindex="-1">
      <p><strong>AI 도우미를 아직 쓸 수 없습니다.</strong> {blockedLine(status)}</p>
      <p class="footnote">{blocked === 'no_consent' ? '동의하면 이 메모를 AI 도우미로 읽을 수 있습니다. 그동안은 ' : '그동안은 '}{manual}</p>
      <div class="capture-actions">
        {#if blocked === 'no_consent'}<button type="button" class="button small" disabled={quiet} onclick={askConsent}>보내는 내용 보고 동의하기</button>
        {:else if blocked === 'unavailable'}<button type="button" class="button secondary small" onclick={() => void loadStatus()}>다시 확인</button>
        {:else if blocked === 'extension_off' || blocked === 'planner_off'}<button type="button" class="button secondary small" onclick={onassistant}>확장 기능 설정 열기</button>
        {:else if blocked !== 'no_key_store'}<button type="button" class="button secondary small" onclick={onassistant}>AI 도우미 설정 열기</button>{/if}
      </div>
    </div>
  {:else}
    <form class="capture-form" novalidate onsubmit={(event) => { event.preventDefault(); void read(); }}>
      <label class="capture-field"><span class="field-label">{kind === 'timetable' ? '시간표 글' : `${noun} 메모`}</span>
        <textarea id={id('note')} bind:this={field} bind:value={text} maxlength={MAX} rows="3" readonly={reading} aria-describedby={id('help')} onkeydown={keydown}
          placeholder={kind === 'tasks' ? '예: 금요일까지 보고서 초안, 내일 오후 3시까지 교수님께 메일, 장보기'
            : kind === 'timetable' ? '예: 자료구조 월·수 10:30–11:45, 운영체제 화·목 13:30–14:45'
            : '예: 다음 주 화요일 오후 3시에 치과, 매주 수요일 저녁 7시 영어 회화'}></textarea></label>
      {#if kind === 'timetable'}
        <p class="footnote capture-help" id={id('help')}>Enter로 읽고 Shift+Enter로 줄을 바꿉니다. 500자까지 읽으니 길면 나눠서 붙여 넣어 주세요. 읽기를 누르면 이 글과 오늘 날짜·시각·시간대를 받는 곳 {status.host}에 보냅니다. 표에 넣은 수업은 시간표를 저장해야 저장됩니다.</p>
      {:else}
        <p class="footnote capture-help" id={id('help')}>Enter로 읽고 Shift+Enter로 줄을 바꿉니다. 읽기를 누르면 이 메모와 오늘 날짜·시각·시간대를 받는 곳 {status.host}에 보냅니다. 고른 초안만 추가되고, 그 전에는 아무것도 저장되지 않습니다.</p>
      {/if}
      <div class="capture-actions">
        {#if reading}
          <p class="capture-wait"><span class="capture-spinner" aria-hidden="true"></span><span>AI가 메모를 읽고 있습니다.</span><span class="capture-elapsed" aria-hidden="true">{elapsed}초</span></p>
          <button type="button" class="button secondary small" id={id('cancel')} onclick={() => void cancel()}>취소</button>
        {:else}
          <span class="capture-count" aria-hidden="true">{length}/{MAX}</span>
          <button class="button small" id={id('read')} aria-disabled={!text.trim() || quiet} onclick={(event) => { if (!text.trim() || quiet) event.preventDefault(); }}>읽기</button>
        {/if}
      </div>
    </form>
  {/if}

  <p class="archive-feedback capture-status" role="status" aria-live="polite">{feedback}</p>
  {#if error}<p class="archive-error" role="alert">{error}{#if budget}<button type="button" class="text-button" onclick={onassistant}>AI 도우미 설정 열기</button>{/if}</p>{/if}

  {#if shown}
    <section class="capture-result" aria-labelledby={id('result')}>
      <h3 class="capture-result-title" id={id('result')} bind:this={heading} tabindex="-1">{kind === 'timetable' ? '표에 넣지 않은 것' : `읽은 ${noun}`}</h3>
      {#if skipped.length}
        <ul class="capture-skipped" aria-labelledby={id('result')}>
          {#each skipped as item, index (index)}<li><span class="capture-draft-title">{item.title}</span><span class="notice-meta">{item.reason}</span></li>{/each}
        </ul>
      {/if}
      {#if rows.length}
        <ul class="capture-drafts" aria-labelledby={id('result')}>
          {#each rows as row (row.key)}
            {@const timeless = !addable(row)}
            <li class="capture-draft" class:added={row.state === 'added'}>
              {#if row.state === 'added'}<span class="capture-mark" aria-hidden="true"><Icon name="check" size={14} /></span>
              {:else}<input type="checkbox" id={id(`pick-${row.key}`)} bind:checked={row.picked} disabled={timeless || row.state !== 'idle' || quiet} aria-describedby={id(`when-${row.key}`)} />{/if}
              <div class="capture-draft-body">
                <label class="capture-draft-title" for={row.state === 'added' ? undefined : id(`pick-${row.key}`)}>{row.draft.title}</label>
                <span class="notice-meta" id={id(`when-${row.key}`)}>
                  {#if row.state === 'added'}<span class="capture-done">추가함</span>{/if}
                  <span class="capture-when">{whenText(row.draft)}</span>
                  {#if repeatText(row.draft)}<span>{repeatText(row.draft)}</span>{/if}
                </span>
                {#if timeless || chips(row).length || guessedAm(row)}
                  <ul class="capture-notes" aria-label={`${row.draft.title} 초안에 대해`}>
                    {#if timeless && row.state !== 'added'}<li class="capture-note warn">시각 필요</li>{/if}
                    {#each chips(row) as note (note)}<li class="capture-note">{note}</li>{/each}
                    {#if guessedAm(row)}
                      <li class="capture-note">{row.switched ? '오후로 바꿈' : '오전으로 읽음'}{#if row.state === 'idle'}<button type="button" class="capture-switch" disabled={quiet} aria-label={`${row.draft.title} 시각을 ${row.switched ? '오전으로 되돌리기' : '오후로 바꾸기'}`} onclick={() => switchMeridiem(row)}>{row.switched ? '오전으로 되돌리기' : '오후로 바꾸기'}</button>{/if}</li>
                    {/if}
                  </ul>
                {/if}
                {#if row.error}<p class="archive-error capture-row-error" role="alert">{row.error}</p>{/if}
              </div>
              {#if row.state !== 'added'}
                <button type="button" class="text-button" id={id(`edit-${row.key}`)} disabled={quiet || row.state !== 'idle'} aria-label={`${row.draft.title} ${timeless ? '시각 정하기' : '고치기'}`} onclick={() => edit(row)}>{timeless ? '시각 정하기' : '고치기'}</button>
              {/if}
            </li>
          {/each}
        </ul>
      {/if}
      {#if leftover}<p class="capture-leftover"><span class="field-label">읽지 못한 부분</span><span class="capture-leftover-text">{leftover}</span></p>{/if}
      {#if idle.length}
        <div class="capture-foot">
          <span class="footnote">{picked.length ? `고른 초안 ${picked.length}개` : '추가할 초안을 골라 주세요.'}</span>
          <button type="button" class="button small" id={id('add')} aria-disabled={!picked.length || quiet} onclick={() => void add()}>{picked.length ? `${noun} ${picked.length}개 추가` : '추가'}</button>
        </div>
      {/if}
    </section>
  {/if}
</section>

{#if consent}<AssistantConsentDialog status={consent} onclose={(outcome) => void consentClosed(outcome)} />{/if}
{#if dialog}<CommitmentDialog commitment={null} date={dialog.draft.date} {zone} seed={dialog.draft} onclose={(outcome) => void dialogClosed(outcome)} />{/if}

<style>
  .capture { display: grid; gap: 8px; padding: 12px 14px; border: 1px solid var(--line); border-radius: 8px; background: var(--surface); }
  .capture-head { display: flex; align-items: baseline; justify-content: space-between; gap: 8px; }
  .capture-head .settings-group-title { margin: 0; }
  .capture-lede { font-size: 12.5px; line-height: 1.55; color: var(--text-2); word-break: keep-all; }
  .capture-guide { display: grid; gap: 6px; padding: 10px 12px; border-left: 2px solid var(--secondary); font-size: 13px; line-height: 1.55; word-break: keep-all; }
  .capture-guide:focus { outline: none; }
  .capture-guide .footnote { margin: 0; }
  .capture-form { display: grid; gap: 6px; }
  .capture-field { display: grid; gap: 4px; }
  .capture-field .field-label { color: var(--secondary); }
  .capture-field textarea { width: 100%; min-width: 0; min-height: 64px; font: inherit; font-size: 13px; line-height: 1.5; color: var(--text); background: var(--field); border: 1px solid var(--line-strong); border-radius: 6px; padding: 6px 8px; resize: vertical; }
  .capture-field textarea:read-only { color: var(--secondary); }
  .capture-help { margin: 0; word-break: keep-all; overflow-wrap: anywhere; }
  .capture-actions { display: flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: 6px 10px; }
  .capture-count { margin-right: auto; font-size: 12px; color: var(--muted); font-variant-numeric: tabular-nums; }
  .capture-wait { display: inline-flex; align-items: center; gap: 6px; margin: 0 auto 0 0; font-size: 12.5px; color: var(--secondary); }
  .capture-elapsed { font-variant-numeric: tabular-nums; }
  .capture-spinner { width: 12px; height: 12px; border: 2px solid var(--line-strong); border-top-color: var(--accent); border-radius: 50%; animation: capture-spin .9s linear infinite; }
  @keyframes capture-spin { to { transform: rotate(360deg); } }
  .capture-status { margin: 0; }
  .capture-result { display: grid; gap: 6px; padding-top: 8px; border-top: 1px solid var(--line); }
  .capture-result-title { font-size: 13px; font-weight: 650; }
  .capture-result-title:focus { outline: none; }
  .capture-drafts { display: grid; gap: 2px; }
  .capture-draft { display: grid; grid-template-columns: auto minmax(0, 1fr) auto; gap: 8px; align-items: start; padding: 6px 4px; border-radius: 6px; }
  .capture-draft:hover { background: var(--hover); }
  .capture-draft input[type=checkbox] { margin-top: 3px; }
  .capture-mark { display: inline-flex; width: 13px; margin-top: 3px; color: var(--accent); }
  .capture-draft-body { display: grid; gap: 3px; min-width: 0; }
  .capture-draft-title { font-size: 13.5px; font-weight: 550; line-height: 1.45; overflow-wrap: anywhere; }
  .capture-draft.added .capture-draft-title { color: var(--secondary); }
  .capture-when { font-variant-numeric: tabular-nums; }
  .capture-done { font-weight: 600; color: var(--accent); }
  .capture-notes { display: flex; flex-wrap: wrap; gap: 4px 6px; }
  .capture-note { display: inline-flex; align-items: center; gap: 6px; max-width: 100%; padding: 1px 10px; border: 1px solid var(--line-strong); border-radius: 13px; font-size: 11.5px; line-height: 1.6; color: var(--secondary); overflow-wrap: anywhere; }
  .capture-note.warn { border-color: var(--danger); color: var(--danger); font-weight: 600; }
  .capture-switch { padding: 0; border: 0; background: none; font: inherit; font-weight: 600; color: var(--accent); cursor: pointer; }
  .capture-switch:hover { text-decoration: underline; }
  .capture-switch:disabled { color: var(--muted); cursor: default; text-decoration: none; }
  .capture-row-error { margin: 0; }
  .capture-skipped { display: grid; gap: 4px; }
  .capture-skipped li { display: grid; gap: 2px; padding: 4px; }
  .capture-leftover { display: grid; gap: 2px; margin: 0; font-size: 12.5px; color: var(--text-2); }
  .capture-leftover .field-label { color: var(--secondary); }
  .capture-leftover-text { white-space: pre-wrap; overflow-wrap: anywhere; }
  .capture-foot { display: flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: 6px 10px; }
  .capture-foot .footnote { margin: 0 auto 0 0; }
  /* The phone (PHASE6-PLAN §2.1): text two steps up and controls a thumb can hit. */
  :global(:root[data-form=phone]) .capture-head { align-items: center; }
  :global(:root[data-form=phone]) .capture-head .text-button,
  :global(:root[data-form=phone]) .capture-draft > .text-button,
  :global(:root[data-form=phone]) .capture .archive-error .text-button { min-height: 44px; padding-inline: 8px; }
  :global(:root[data-form=phone]) .capture-lede,
  :global(:root[data-form=phone]) .capture-wait,
  :global(:root[data-form=phone]) .capture-leftover { font-size: 14px; }
  :global(:root[data-form=phone]) .capture-guide,
  :global(:root[data-form=phone]) .capture-result-title,
  :global(:root[data-form=phone]) .capture-draft-title { font-size: 15px; }
  :global(:root[data-form=phone]) .capture-field textarea { min-height: 96px; font-size: 15px; }
  :global(:root[data-form=phone]) .capture-count,
  :global(:root[data-form=phone]) .capture-note,
  :global(:root[data-form=phone]) .capture .footnote,
  :global(:root[data-form=phone]) .capture .notice-meta { font-size: 13px; }
  :global(:root[data-form=phone]) .capture .archive-error,
  :global(:root[data-form=phone]) .capture .archive-feedback,
  :global(:root[data-form=phone]) .capture .field-label { font-size: 14px; }
  :global(:root[data-form=phone]) .capture-actions .button,
  :global(:root[data-form=phone]) .capture-foot .button { min-height: 44px; padding-inline: 18px; }
  :global(:root[data-form=phone]) .capture-draft { align-items: center; min-height: 52px; }
  :global(:root[data-form=phone]) .capture-draft input[type=checkbox] { width: 20px; height: 20px; margin: 0; }
  :global(:root[data-form=phone]) .capture-switch { min-height: 32px; }
  /* A tap leaves :hover on the row touched. */
  :global(:root[data-form=phone]) .capture-draft:hover { background: none; }
</style>
