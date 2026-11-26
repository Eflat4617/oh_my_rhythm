<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { AssistantStatus, PlannerAvailability, PlannerDraftEvidence, PlannerDraftStep, PlannerError, PlannerIntakeAnswer, PlannerIntakeApproval, PlannerIntakeDraft, PlannerIntakeField, PlannerIntakeInput, PlannerIntakeInputView, PlannerIntakeQuestion, PlannerIntakeSession, PlannerIntakeStart, PlannerIntakeValue, PlannerIssue, PlannerNote, PlannerNotePage, PlannerNoticeReading, PlannerPlan, PlannerPlanVersion, PlannerTask, PlannerTemplate, PlannerTypeConfirmation, PlannerViolation } from './types';
  import { wallTime } from './archive-format';
  import { blockedText } from './assistant';
  import { clock } from './clock.svelte';
  import { confirmAction } from './confirm';
  import { durationLabel, instantLabel, isStale, planHorizon, plannerError, plannerErrorCode, plannerIssues, policies, priorities, spanLabel, systemZone, violationText, zonedInstant, zonedParts, type PlanRequest } from './planner';
  import AssistantConsentDialog from './AssistantConsentDialog.svelte';
  import Hint from './Hint.svelte';
  import Icon from './Icon.svelte';
  import PlanCandidates from './PlanCandidates.svelte';
  import SheetClose from './SheetClose.svelte';
  import TimeField from './TimeField.svelte';
  import { fade } from './motion';

  // 계획 세우기 (PHASE2-PLAN §2.6, §2.8), the dialog App opens from a 과제, a
  // notice or the 할 일 page with `request` filled in. Nothing is stored until
  // the first 다음 starts the intake; closing before approval cancels it, which
  // leaves its goal without tasks. Stages: 정보 (what the work is) → 질문 (the
  // session's rounds) → 단계 (the draft, saved when edited, then approved: the
  // tasks exist from here on) → 일정안 (a plan for the goal, one candidate
  // approved; skipped while there are no hours) → 완료. A request with a goal
  // (일정 잡기 on the 할 일 page) schedules tasks that already exist: it opens at
  // 일정안 for that goal, titled 일정 잡기, without the earlier stages. A request
  // with a task (a 할 일 row's 계획하기, DECISIONS D28) does the same for that
  // one task, planned by id with the open tasks it waits for.
  //
  // With the AI 도우미 (PHASE3-PLAN §2.3) a session started while it can be
  // used is an AI one: the step that ends the questions (or confirms a similar
  // 틀, or 다시 시도) waits while the AI writes the draft, which is a
  // suggestion shown as the AI's. The wait offers 직접 쓰기로 바꾸기
  // (planner_manual_intake, the manual draft), and so does an interrupted call
  // beside 다시 시도. Before the draft, notes are linked to the goal as the
  // AI's ground; the draft names the notes its evidence cites. A title like a
  // saved 틀 first asks whether to plan like it.
  //
  // A notice's own 계획 세우기 (PHASE4-PLAN §2.6; DECISIONS D9, D44) first has
  // the AI 도우미 read the notice while it is ready and 공지에서 요건 읽기 is on:
  // the wait offers 직접 쓰기로 바꾸기, then 정보 shows what it read and marks
  // the fields it filled, which stay editable. A Cybercampus course notice,
  // a failed read and 직접 쓰기 keep Rhythm's own prefill.
  let { request, withAssistant = false, onclose, onapproved, onscheduled, ontodos, ontoday, onsettings, onassistant }: {
    request: PlanRequest;
    // The AI 도우미 extension is on: its state is read and shown.
    withAssistant?: boolean;
    onclose: () => void;
    // Approval made these tasks.
    onapproved: (tasks: PlannerTask[]) => void;
    // A candidate was approved: its blocks are in force.
    onscheduled: () => void;
    // Each closes the dialog and opens 할 일, 오늘 or 설정 › 계획.
    ontodos: () => void;
    ontoday: () => void;
    onsettings: () => void;
    // Closes the dialog and opens 설정 › AI 도우미.
    onassistant?: () => void;
  } = $props();

  // 틀 (a similar saved template to confirm) counts as 질문, an interrupted AI call as 단계.
  type Stage = 'info' | 'type' | 'questions' | 'draft' | 'interrupted' | 'schedule' | 'done';
  const progress: [Stage, string][] = [['info', '정보'], ['questions', '질문'], ['draft', '단계'], ['schedule', '일정안']];
  const STEP_OF: Partial<Record<Stage, Stage>> = { type: 'questions', interrupted: 'draft' };
  const FIELDS: PlannerIntakeField[] = ['deliverable', 'due_at', 'estimated_scope', 'current_progress', 'availability_confirmed', 'prerequisites', 'priority', 'max_focus_minutes', 'review_needed'];
  const LABELS: Record<PlannerIntakeField, string> = {
    deliverable: '결과물', due_at: '마감', estimated_scope: '일의 크기', current_progress: '진행 정도', availability_confirmed: '쓸 시간 확인',
    prerequisites: '먼저 필요한 것', priority: '우선순위', max_focus_minutes: '최대 집중 시간', review_needed: '검토 단계',
  };
  // The choices a question's select offers; fields without one take text (or a date for the due).
  const CHOICES: Partial<Record<PlannerIntakeField, [string, string][]>> = {
    estimated_scope: [['small', '작음'], ['medium', '보통'], ['large', '큼']],
    current_progress: [['0', '아직 시작 전'], ['0.25', '4분의 1쯤'], ['0.5', '절반쯤'], ['0.75', '4분의 3쯤'], ['0.9', '거의 다 함']],
    availability_confirmed: [['yes', '예'], ['no', '아니요']],
    priority: priorities.map(([value, label]) => [String(value), `${value} · ${label}`]),
    max_focus_minutes: [25, 30, 45, 60, 90, 120].map((minutes) => [String(minutes), durationLabel(minutes)]),
    review_needed: [['yes', '예'], ['no', '아니요']],
  };
  const KINDS: [PlannerDraftStep['kind'], string][] = [['prep', '준비'], ['work', '작업'], ['review', '검토'], ['buffer', '여유']];
  const KIND_NAMES = Object.fromEntries(KINDS) as Record<PlannerDraftStep['kind'], string>;
  const MIN_STEPS = 3;
  const MAX_STEPS = 12;
  // A due question answered with a day alone means its last minute.
  const DAY_END = '23:59';
  const STALE = '그사이 다른 곳에서 이 계획 세우기가 바뀌어 최신 내용을 다시 불러왔습니다. 확인한 뒤 다시 시도해 주세요.';
  const ENDED = '이 계획 세우기는 그사이 다른 곳에서 끝났습니다. 닫은 뒤 다시 시작해 주세요.';
  const HOURS_CHANGED = '그사이 가용 시간이나 약속이 바뀌어 일정안을 다시 만들었습니다. 확인한 뒤 다시 골라 주세요.';
  const PLAN_CHANGED = '그사이 다른 곳에서 일정안이 바뀌어 다시 불러왔습니다. 확인한 뒤 다시 골라 주세요.';
  const NOTE_CHANGED = '그사이 다른 곳에서 노트가 바뀌어 다시 불러왔습니다. 다시 시도해 주세요.';
  // The wait reads the session this long after its step went out, then every POLL.
  const FIRST_LOOK = 600;
  const POLL = 3_000;
  // Past this the wait says it is taking longer than usual.
  const SLOW = 90_000;

  let dialog: HTMLDialogElement;
  let heading = $state<HTMLHeadingElement>();
  let stage = $state<Stage>('info');
  let ready = $state(false);
  let busy = $state(false);
  let error = $state('');
  let feedback = $state('');
  // The session ended elsewhere: nothing is left to cancel or send.
  let ended = $state(false);
  let session = $state<PlannerIntakeSession | null>(null);
  let info = $state({ title: '', date: '', time: null as string | null, deliverable: '', description: '' });
  // A round's answers by field: the select or text value, and 모름.
  let values = $state<Record<string, string>>({});
  let unknown = $state<Record<string, boolean>>({});
  let answerDate = $state('');
  let answerTime = $state<string | null>(null);
  // The draft as edited here; `edited` until it is saved.
  let steps = $state<PlannerDraftStep[]>([]);
  let edited = $state(false);
  let details = $state<Record<string, boolean>>({});
  let issues = $state<PlannerIssue[]>([]);
  let made = $state<PlannerTask[]>([]);
  // The owner's hours as last read; null until then, or when the read failed.
  let hours = $state<PlannerAvailability | null>(null);
  // 일정안: the plan made for the goal, the candidate picked, the rules an
  // approval broke, and the version the approval wrote.
  let plan = $state<PlannerPlan | null>(null);
  let picked = $state<string | null>(null);
  let violations = $state<PlannerViolation[]>([]);
  let scheduled = $state<PlannerPlanVersion | null>(null);
  let zone = $state(systemZone());
  // The AI 도우미 as last read (only while its extension is on); null until then, or when the read failed.
  let assistant = $state<AssistantStatus | null>(null);
  let consenting = $state(false);
  // Saved 틀 by id, as detection proposed or the session confirmed them: null once one cannot be read.
  let templates = $state<Record<string, PlannerTemplate | null>>({});
  // An AI step: when the screen first read the session waiting for the AI (the wait shows from then), null otherwise.
  let waitSince = $state<number | null>(null);
  let now = $state(Date.now());
  let stopping = $state(false);
  // How a session meant for the AI got the manual draft: its call failed, or 직접 쓰기 stopped or replaced it.
  let fallback = $state<'failed' | 'switched' | null>(null);
  // The goal's notes (the AI's ground, before the draft), and the picker's search and results.
  let linked = $state<PlannerNote[] | null>(null);
  let linkedFailed = $state(false);
  let picking = $state(false);
  let pickQuery = $state('');
  let picks = $state<PlannerNote[] | null>(null);
  let noteBusy = $state(false);
  let noteError = $state('');
  // The notes the draft's evidence cites, by id: null once one cannot be read.
  let cited = $state<Record<string, PlannerNote | null>>({});
  // 공지에서 요건 읽기: what the AI 도우미 read, and the fields as it filled them (a field still so is marked as read).
  let reading = $state<PlannerNoticeReading | null>(null);
  let readFields = $state<{ date: string; time: string | null; deliverable: string; description: string } | null>(null);
  // While the notice is read: since when (the wait shows), and the read's request id.
  let readSince = $state<number | null>(null);
  let readRequest = '';
  let readTurn = 0;
  // How a read ended without a reading: the backend's words and whether trying again may help; or 직접 쓰기 stopped it.
  let readFailure = $state<{ message: string; again: boolean } | null>(null);
  let readSwitched = $state(false);
  // The description field shows once a reading filled it.
  let described = $state(false);
  let opener: HTMLElement | null = null;
  // A step's command is out and waits for the AI; `takeover` lets 직접 쓰기 or 닫기 answer for it.
  // Each takeover moves `turn` on: the step's own answer, the session its stopped call left, is dropped.
  let stepOut = false;
  let takeover: (() => void) | null = null;
  let turn = 0;
  let following = false;
  let pickTimer: ReturnType<typeof setTimeout> | undefined;
  let closing = false;
  let disposed = false;
  // 일정 잡기: the goal to schedule, whose open tasks stand in for the ones an approval makes.
  let goal = $derived(request.goal ?? null);
  // 계획하기: the one task to schedule.
  let single = $derived(request.task ?? null);
  // Either: tasks that exist already, scheduled from 일정안 on.
  let existing = $derived(Boolean(goal || single));
  // A notice's own 계획 세우기 names the notice; a Cybercampus course notice never goes to the AI 도우미 (D44).
  let noticeId = $derived(request.notice_id ?? null);
  let courseNotice = $derived(request.origin?.kind === 'notice' && request.origin.reference[0] === 'cybercampus');
  // The notice can be read now: a public one, before the intake starts, with the AI 도우미 ready and the switch on.
  let readable = $derived(noticeId !== null && !courseNotice && !session && Boolean(assistant?.ready && assistant.notice_requirements));
  // The reading's lists that are not empty, folded under 정보.
  let readLists = $derived(reading ? ([['요건', reading.requirements], ['제출물', reading.deliverables], ['참고', reading.notes]] as [string, string[]][]).filter(([, items]) => items.length) : []);
  let readElapsed = $derived(readSince === null ? 0 : Math.max(0, now - readSince));
  // The fields still as the reading filled them.
  let readDue = $derived(reading?.deadline.state === 'picked' && readFields !== null && info.date === readFields.date && info.time === readFields.time);
  let readDeliverable = $derived(Boolean(readFields?.deliverable) && info.deliverable === readFields!.deliverable);
  let readDescription = $derived(Boolean(readFields?.description) && info.description === readFields!.description);
  // What stays when the dialog closes before a schedule is approved.
  let kept = $derived(existing ? '할 일은 그대로 남습니다.' : '만든 할 일은 그대로 남습니다.');

  let current = $derived(progress.findIndex(([id]) => id === (STEP_OF[stage] ?? stage)));
  let waiting = $derived(waitSince !== null);
  let elapsed = $derived(waitSince === null ? 0 : Math.max(0, now - waitSince));
  // The 틀 detection proposes, and the one a draft was made like.
  let proposed = $derived(session?.detected_type?.template_id ?? null);
  let confirmed = $derived(session?.template_id ? templates[session.template_id] : undefined);
  let evidence = $derived(session?.draft?.evidence ?? []);
  // Notes the picker offers: those not linked yet.
  let offered = $derived((picks ?? []).filter((note) => !linked?.some((item) => item.id === note.id)));
  let totals = $derived({
    usual: steps.reduce((sum, step) => sum + (Number(step.estimate.p50_minutes) || 0), 0),
    cautious: steps.reduce((sum, step) => sum + (Number(step.estimate.p90_minutes) || 0), 0),
  });
  // Issues of the draft as a whole, and those the rows show: a step key or a /steps/<i>/… path.
  let general = $derived(issues.filter((issue) => !steps.some((step, index) => issueOf(issue, step, index))));
  // Without a weekly window (or an extra day) there is no time to plan in.
  let noHours = $derived(hours !== null && !hours.rules.length && !hours.exceptions.some((day) => day.kind === 'extra'));
  let titles = $derived(Object.fromEntries(made.map((task) => [task.id, task.title])));
  let choice = $derived(plan?.candidates.find((candidate) => candidate.id === picked) ?? null);
  let approvable = $derived(plan?.candidates.some((candidate) => candidate.feasible) ?? false);
  let shortage = $derived(Math.ceil(plan?.candidates[0]?.capacity_deficit_min ?? 0));
  let first = $derived([...scheduled?.blocks ?? []].sort((a, b) => a.start_at.localeCompare(b.start_at))[0] ?? null);

  onMount(() => {
    opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    dialog.showModal();
    // Whether a session would be an AI one (and a notice read), said before it starts.
    const status = withAssistant
      ? invoke<AssistantStatus>('assistant_status').then((value) => { if (!disposed) assistant = value; }, () => {})
      : Promise.resolve();
    // The owner's zone reads and writes the due; without it the device's zone stands in.
    void invoke<PlannerAvailability>('planner_get_availability')
      .then((value) => { hours = value; zone = value.time_zone; })
      .catch(() => {})
      .finally(async () => {
        if (disposed) return;
        info = infoOf(request);
        if (goal || single) {
          made = (goal ?? single)!.tasks;
          stage = 'schedule';
          ready = true;
          void send(() => schedule(false));
          return;
        }
        // A notice's own 계획 세우기 reads the notice first when the AI 도우미 can.
        if (noticeId !== null && !courseNotice) await status;
        if (disposed) return;
        ready = true;
        if (readable) void readNotice();
        else void tick().then(() => document.getElementById('plan-title')?.focus());
      });
    return () => {
      disposed = true;
      clearTimeout(pickTimer);
      // Nobody waits for a read any more.
      if (readRequest) void invoke('planner_cancel_parse', { requestId: readRequest }).catch(() => {});
    };
  });

  // The waits' clock.
  $effect(() => {
    if (!waiting && readSince === null) return;
    now = Date.now();
    const timer = setInterval(() => now = Date.now(), 1_000);
    return () => clearInterval(timer);
  });

  function infoOf(request: PlanRequest) {
    const due = request.due_date ? { date: request.due_date, time: null } : request.due_at ? zonedParts(Date.parse(request.due_at), zone) : null;
    return { title: request.title, date: due?.date ?? '', time: due?.time ?? null, deliverable: '', description: '' };
  }

  // 공지에서 요건 읽기: the notice's title and text (masked) and the dates
  // Rhythm found in it go to the AI 도우미, which reads its requirements,
  // deliverables and deadline (one of those dates, or none). Nothing is
  // stored; the fields take what it read. A failure keeps the fields as they
  // were and says why.
  async function readNotice() {
    if (!readable || readSince !== null || noticeId === null) return;
    const current = crypto.randomUUID();
    const mine = ++readTurn;
    readRequest = current;
    readFailure = null;
    readSwitched = false;
    error = '';
    feedback = '';
    readSince = Date.now();
    await focusHeading();
    try {
      const result = await invoke<PlannerNoticeReading>('planner_read_notice', { documentId: noticeId, requestId: current });
      if (disposed || mine !== readTurn) return;
      const input = result.intake.input;
      const due = input.due_date ? { date: input.due_date, time: null } : input.due_at ? zonedParts(Date.parse(input.due_at), zone) : { date: '', time: null };
      reading = result;
      info = { title: input.title, date: due.date, time: due.time, deliverable: input.deliverable ?? '', description: input.description ?? '' };
      readFields = { date: info.date, time: info.time, deliverable: info.deliverable, description: info.description };
      described = Boolean(info.description);
    } catch (reason) {
      if (disposed || mine !== readTurn) return;
      const code = plannerErrorCode(reason);
      // Only a read that failed on the way (not a refusal of this notice or a used-up budget) may go through again.
      readFailure = { message: plannerError(reason), again: code === 'llm_unavailable' };
      // The AI 도우미 may have changed meanwhile: what 정보 says of it follows.
      if (code === 'llm_unavailable') {
        try { assistant = await invoke<AssistantStatus>('assistant_status'); } catch { /* The line stays as it was. */ }
      }
    } finally {
      if (mine === readTurn) {
        readSince = null;
        readRequest = '';
      }
    }
    if (!disposed && mine === readTurn) await focusHeading();
  }

  // 직접 쓰기로 바꾸기 while the notice is read: the read stops (its answer is
  // dropped) and 정보 keeps Rhythm's own prefill.
  async function stopReading() {
    if (readSince === null) return;
    const running = readRequest;
    readTurn++;
    readSince = null;
    readRequest = '';
    readSwitched = true;
    await focusHeading();
    if (running) {
      try { await invoke('planner_cancel_parse', { requestId: running }); }
      catch { /* The read ends on its own; its answer is dropped either way. */ }
    }
  }

  const copy = <T,>(value: T): T => JSON.parse(JSON.stringify(value));

  // "12초", "1분 5초".
  function elapsedLabel(ms: number): string {
    const seconds = Math.floor(ms / 1_000);
    return seconds < 60 ? `${seconds}초` : `${Math.floor(seconds / 60)}분 ${seconds % 60}초`;
  }

  async function focusHeading() {
    await tick();
    heading?.focus();
  }

  function issueOf(issue: PlannerIssue, step: PlannerDraftStep, index: number): boolean {
    return issue.path === step.key || issue.path.startsWith(`/steps/${index}/`);
  }

  // One command at a time; `recover` reads a failure.
  async function send(action: () => Promise<void>, recover: (reason: unknown) => Promise<void> = intakeFailed) {
    if (busy || ended) return;
    busy = true;
    error = '';
    feedback = '';
    issues = [];
    violations = [];
    try {
      await action();
    } catch (reason) {
      await recover(reason);
    } finally {
      busy = false;
    }
  }

  // A session changed or ended elsewhere is read again; a refused draft names its steps.
  async function intakeFailed(reason: unknown) {
    const code = plannerErrorCode(reason);
    if (session && (isStale(reason) || code === 'illegal_transition' || code === 'not_found')) await reread();
    else if (stage === 'draft' && plannerIssues(reason).length) {
      issues = plannerIssues(reason);
      error = '고칠 곳이 있습니다. 표시한 단계를 확인해 주세요.';
      await tick();
      dialog.querySelector('.plan-issue')?.scrollIntoView({ block: 'nearest' });
    }
    else error = plannerError(reason);
  }

  async function reread() {
    try {
      const fresh = await invoke<PlannerIntakeSession>('planner_get_intake', { id: session!.id });
      if (fresh.state !== 'type_detection' && fresh.state !== 'clarification' && fresh.state !== 'decomposition') {
        session = fresh;
        ended = true;
        error = ENDED;
        return;
      }
      await show(fresh);
      error = STALE;
    } catch {
      ended = true;
      error = ENDED;
    }
  }

  // Shows a session: a similar 틀 to confirm, its questions while it asks, its
  // draft once there is one, or an AI call that was cut off. A new round
  // starts blank; local edits of the draft stay until saved. A session read as
  // waiting for the AI while no step here waits for it is read again until it
  // is not.
  async function show(next: PlannerIntakeSession) {
    const before = stage;
    const round = session?.state === 'clarification' ? session.round : null;
    session = next;
    if (next.state === 'type_detection' && next.detected_type?.classification === 'similar') {
      stage = 'type';
      if (next.detected_type.template_id) void readTemplate(next.detected_type.template_id);
    } else if (next.state === 'clarification') {
      stage = 'questions';
      if (round !== next.round) {
        values = {};
        unknown = {};
        answerDate = '';
        answerTime = null;
        if (before === 'questions') await focusHeading();
      }
    } else if (next.draft) {
      stage = 'draft';
      if (!edited) steps = copy(next.draft.steps);
      if (next.template_id) void readTemplate(next.template_id);
      readCited(next.draft.evidence ?? []);
    } else if (next.state === 'decomposition' && !next.manual && next.error?.code === 'ai_interrupted') {
      stage = 'interrupted';
    }
    // Before its draft an AI session takes notes for its goal.
    if (!next.manual && (stage === 'type' || stage === 'questions') && linked === null && !linkedFailed) void readLinked();
    if (next.ai_waiting) {
      if (!stepOut) void follow(next.id);
    } else if (!stepOut) {
      waitSince = null;
    }
    if (stage !== before) await focusHeading();
  }

  // A step that may bring an AI session to its draft: the command waits while
  // the AI writes it (about 250 s at most). Once a read shows the session
  // waiting for the AI the stage gives way to the wait, which offers 직접
  // 쓰기로 바꾸기; that or 닫기 then answers for the step, whose own answer is
  // the stopped call's. A manual session's step answers at once.
  async function advance(command: () => Promise<PlannerIntakeSession>, recover: (reason: unknown) => Promise<void> = aiFailed) {
    const open = session;
    if (!open) return;
    await send(async () => {
      if (open.manual) {
        await show(await command());
        return;
      }
      stepOut = true;
      const mine = ++turn;
      const started = Date.now();
      const pending = command();
      pending.catch(() => {});
      const taken = new Promise<null>((resolve) => takeover = () => resolve(null));
      void watch(open.id, pending, started);
      try {
        const next = await Promise.race([pending, taken]);
        if (!next || mine !== turn || disposed || closing) return;
        // A call that failed, or that the AI 도우미 going off stopped, left the manual draft.
        if (next.manual && next.draft) fallback = 'failed';
        stepOut = false;
        await show(next);
        await focusHeading();
      } catch (reason) {
        // After a takeover the step's own failure is no longer the screen's.
        if (mine === turn && !disposed && !closing) throw reason;
      } finally {
        stepOut = false;
        takeover = null;
        if (!session?.ai_waiting) waitSince = null;
      }
    }, recover);
  }

  // Reads the session while its step is out: the wait shows once it reads as waiting for the AI.
  async function watch(id: string, pending: Promise<unknown>, started: number) {
    let settled = false;
    void pending.then(() => settled = true, () => settled = true);
    for (let delay = FIRST_LOOK; ; delay = POLL) {
      await new Promise((resolve) => setTimeout(resolve, delay));
      if (settled || disposed || closing || !stepOut) return;
      try {
        const fresh = await invoke<PlannerIntakeSession>('planner_get_intake', { id });
        if (settled || disposed || closing || !stepOut) return;
        if (fresh.ai_waiting) {
          waitSince = started;
          await focusHeading();
          return;
        }
      } catch { /* The step's own answer says how it went. */ }
    }
  }

  // A session read as waiting for the AI while no step here waits for it (its
  // step was lost): read again every few seconds until it says how the call
  // ended (a read marks a call nothing holds any more as interrupted).
  async function follow(id: string) {
    if (following) return;
    following = true;
    waitSince ??= Date.now();
    try {
      while (!disposed && !closing && !stepOut && session?.id === id && session.ai_waiting) {
        await new Promise((resolve) => setTimeout(resolve, POLL));
        if (disposed || closing || stepOut) return;
        try {
          await show(await invoke<PlannerIntakeSession>('planner_get_intake', { id }));
        } catch (reason) {
          await intakeFailed(reason);
          return;
        }
      }
    } finally {
      following = false;
      if (!stepOut && !session?.ai_waiting) waitSince = null;
    }
  }

  // A used-up budget left the manual draft: it is read and shown under the
  // backend's words. Anything else is read like any intake failure.
  async function aiFailed(reason: unknown) {
    if (plannerErrorCode(reason) !== 'budget_exceeded' || !session) return intakeFailed(reason);
    try {
      fallback = 'failed';
      await show(await invoke<PlannerIntakeSession>('planner_get_intake', { id: session.id }));
    } catch { /* The words below still say what happened. */ }
    error = plannerError(reason);
  }

  // 직접 쓰기로 바꾸기: stops the AI's call (the backend waits up to 5 s for it)
  // and the session goes on without AI: its questions, or the manual draft
  // once the call was writing one. While a step waits the version is read
  // first, since that step's answers moved it; a call that ended meanwhile
  // shows its own outcome instead.
  async function writeOwn() {
    const open = session;
    if (!open || open.manual || stopping || ended || (busy && !stepOut)) return;
    stopping = true;
    error = '';
    feedback = '';
    try {
      const out = stepOut || open.ai_waiting;
      const fresh = out ? await invoke<PlannerIntakeSession>('planner_get_intake', { id: open.id }) : open;
      if (out && !fresh.ai_waiting) {
        if (!stepOut) await show(fresh);
        return;
      }
      turn++;
      const next = await invoke<PlannerIntakeSession>('planner_manual_intake', { id: open.id, expectedVersion: fresh.version });
      takeover?.();
      stepOut = false;
      fallback = 'switched';
      waitSince = null;
      await show(next);
      await focusHeading();
    } catch (reason) {
      // The step's answer was dropped for this one: what the session holds now is read instead.
      takeover?.();
      stepOut = false;
      waitSince = null;
      await intakeFailed(reason);
    } finally {
      stopping = false;
    }
  }

  // 틀: plan like the proposed template, or not (then the questions).
  async function confirmType(similar: boolean) {
    const open = session;
    const id = open?.detected_type?.template_id ?? null;
    if (!open || (similar && !id)) return;
    const confirmation: PlannerTypeConfirmation = similar ? { similar: true, template_id: id! } : { similar: false };
    await advance(() => invoke<PlannerIntakeSession>('planner_confirm_intake_type', { id: open.id, confirmation, expectedVersion: open.version }), async (reason) => {
      // The 틀 was deleted meanwhile.
      if (similar && plannerErrorCode(reason) === 'not_found') {
        templates[id!] = null;
        error = plannerError(reason);
      } else {
        await aiFailed(reason);
      }
    });
  }

  // 다시 시도: the interrupted call runs again (a new charge).
  async function retry() {
    const open = session;
    if (!open) return;
    await advance(() => invoke<PlannerIntakeSession>('planner_resume_intake', { id: open.id, expectedVersion: open.version }));
  }

  // The consent dialog closed: consent on record makes the next session an AI one.
  async function consented(outcome: { status?: AssistantStatus; error?: string } | null) {
    consenting = false;
    if (outcome?.status) {
      assistant = outcome.status;
      if (outcome.status.ready) feedback = '동의를 기록했습니다. 다음을 누르면 AI 도우미가 단계 초안을 만듭니다.';
      await tick();
      document.getElementById('plan-mode-title')?.focus();
    } else if (outcome?.error) {
      error = outcome.error;
      try { assistant = await invoke<AssistantStatus>('assistant_status'); } catch { /* The line stays as it was. */ }
    }
  }

  // Each saved 틀 or note is read once; one that cannot be read is null.
  const asked = new Set<string>();
  async function readTemplate(id: string) {
    if (asked.has(`template:${id}`)) return;
    asked.add(`template:${id}`);
    try { templates[id] = await invoke<PlannerTemplate>('planner_get_template', { id }); }
    catch { templates[id] = null; }
  }

  function readCited(items: PlannerDraftEvidence[]) {
    for (const id of new Set(items.map((item) => item.note_id))) {
      if (asked.has(`note:${id}`)) continue;
      asked.add(`note:${id}`);
      invoke<PlannerNote>('planner_get_note', { id }).then((note) => cited[id] = note, () => cited[id] = null);
    }
  }

  // The notes linked to the session's goal, the AI's ground.
  async function readLinked() {
    const open = session;
    if (!open) return;
    try {
      linked = (await invoke<PlannerNotePage>('planner_list_notes', { query: { target_kind: 'goal', target_id: open.goal_id, limit: 100 } })).items;
      linkedFailed = false;
    } catch {
      linkedFailed = true;
    }
  }

  async function openPicker() {
    picking = true;
    pickQuery = '';
    picks = null;
    noteError = '';
    await tick();
    document.getElementById('plan-ground-search')?.focus();
    await searchNotes();
  }

  async function closePicker() {
    picking = false;
    clearTimeout(pickTimer);
    await tick();
    document.getElementById('plan-ground-add')?.focus();
  }

  function queueSearch() {
    clearTimeout(pickTimer);
    pickTimer = setTimeout(() => void searchNotes(), 250);
  }

  // The picker lists the notes the search finds (the newest without one); a late answer of an older search is dropped.
  async function searchNotes() {
    const q = pickQuery.trim();
    try {
      const page = await invoke<PlannerNotePage>('planner_list_notes', { query: q ? { q, limit: 20 } : { limit: 20 } });
      if (pickQuery.trim() === q) picks = page.items;
    } catch (reason) {
      picks = [];
      noteError = plannerError(reason);
    }
  }

  // Escape closes the picker alone, and Enter in its search never sends the answers.
  function pickerKey(event: KeyboardEvent) {
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      void closePicker();
    } else if (event.key === 'Enter' && event.target instanceof HTMLInputElement) {
      event.preventDefault();
    }
  }

  // Linking and unlinking write the note at its version; a note changed elsewhere is read again.
  async function relink(note: PlannerNote, write: (goal: string) => Promise<unknown>, done: string) {
    const open = session;
    if (!open || noteBusy || busy) return;
    noteBusy = true;
    noteError = '';
    feedback = '';
    try {
      await write(open.goal_id);
      feedback = done;
    } catch (reason) {
      noteError = isStale(reason) ? NOTE_CHANGED : plannerError(reason);
      if (picking) await searchNotes();
    } finally {
      await readLinked();
      noteBusy = false;
      await tick();
      document.getElementById(picking ? 'plan-ground-search' : 'plan-ground-add')?.focus();
    }
  }

  function linkNote(note: PlannerNote) {
    return relink(note, (goal) => invoke<PlannerNote>('planner_add_note_link', { id: note.id, link: { target_kind: 'goal', target_id: goal }, expectedVersion: note.version }),
      `‘${note.title}’ 노트를 붙였습니다.`);
  }

  function unlinkNote(note: PlannerNote) {
    const link = note.links.find((item) => item.target_kind === 'goal' && item.target_id === session?.goal_id);
    if (!link) return;
    return relink(note, () => invoke<PlannerNote>('planner_remove_note_link', { id: note.id, linkId: link.id, expectedVersion: note.version }),
      `‘${note.title}’ 노트를 뗐습니다.`);
  }

  // Which part of its note an evidence item cites: the section's heading and
  // paragraph as the call sent them, or the section's hash for a draft
  // written before they were kept.
  function sectionLabel(item: PlannerDraftEvidence): string {
    if (item.section_index === null || item.section_index === undefined) return `구간 #${item.section_hash.slice(0, 8)}`;
    const paragraph = item.section_index === 0 ? '첫 문단' : `${item.section_index + 1}번째 문단`;
    return item.section_heading ? `‘${item.section_heading}’ 부분, ${paragraph}` : paragraph;
  }

  // The draft's step label of an evidence key; null for a step taken out since.
  function stepLabel(key: string): string | null {
    const index = steps.findIndex((step) => step.key === key);
    return index < 0 ? null : `${index + 1}단계 · ${steps[index].title || '이름 없음'}`;
  }

  async function start(event: SubmitEvent) {
    event.preventDefault();
    const title = info.title.trim();
    if (!title) return;
    const input: PlannerIntakeInput = { title };
    if (info.date) {
      if (info.time) input.due_at = zonedInstant(info.date, info.time, zone);
      else input.due_date = info.date;
    }
    if (info.deliverable.trim()) input.deliverable = info.deliverable.trim();
    if (info.description.trim()) input.description = info.description.trim();
    const intake: PlannerIntakeStart = { input };
    if (request.origin) intake.origin = request.origin;
    await send(async () => show(await invoke<PlannerIntakeSession>('planner_start_intake', { intake })));
  }

  function valueOf(field: PlannerIntakeField): PlannerIntakeValue {
    if (field === 'due_at') return answerDate ? zonedInstant(answerDate, answerTime ?? DAY_END, zone) : null;
    const raw = (values[field] ?? '').trim();
    if (!raw) return null;
    if (field === 'availability_confirmed' || field === 'review_needed') return raw === 'yes';
    if (field === 'current_progress' || field === 'priority' || field === 'max_focus_minutes') return Number(raw);
    return raw;
  }

  // 모름 is its own answer; a question left blank is skipped.
  function answerOf(question: PlannerIntakeQuestion): PlannerIntakeAnswer {
    const field = question.field;
    if (unknown[field]) return { question_key: field, action: 'idk' };
    const value = valueOf(field);
    return value === null ? { question_key: field, action: 'skip' } : { question_key: field, action: 'answer', value };
  }

  // A round without questions knew every field: one known field sent again moves it on.
  function repeated(input: PlannerIntakeInputView): PlannerIntakeAnswer[] {
    const field = FIELDS.find((key) => input[key] !== null);
    return field ? [{ question_key: field, action: 'answer', value: input[field] as PlannerIntakeValue }] : [];
  }

  async function answer(event: SubmitEvent) {
    event.preventDefault();
    const open = session;
    if (!open) return;
    const answers = open.questions.length ? open.questions.map(answerOf) : repeated(open.input);
    await advance(() => invoke<PlannerIntakeSession>('planner_answer_intake', { id: open.id, answers, expectedVersion: open.version }));
  }

  function patch(index: number, change: Partial<PlannerDraftStep>) {
    steps[index] = { ...steps[index], ...change };
    edited = true;
  }

  function setMinutes(index: number, key: 'p50_minutes' | 'p90_minutes', text: string) {
    const minutes = Number(text);
    patch(index, { estimate: { ...steps[index].estimate, [key]: Number.isFinite(minutes) ? minutes : 0 } });
  }

  function toggleDependency(index: number, key: string) {
    const step = steps[index];
    patch(index, { depends_on: step.depends_on.includes(key) ? step.depends_on.filter((item) => item !== key) : [...step.depends_on, key] });
  }

  async function addStep() {
    if (steps.length >= MAX_STEPS) return;
    const key = Array.from({ length: 99 }, (_, index) => `s${index + 1}`).find((candidate) => !steps.some((step) => step.key === candidate))!;
    steps.push({ key, title: '', deliverable: '', done_criteria: '', kind: 'work', estimate: { p50_minutes: 30, p90_minutes: 45 }, depends_on: [], splittable: true });
    edited = true;
    await tick();
    document.getElementById(`plan-step-title-${key}`)?.focus();
  }

  // A step taken out takes every "먼저 끝낼 단계" that named it.
  async function removeStep(index: number) {
    if (steps.length <= MIN_STEPS) return;
    const key = steps[index].key;
    steps = steps.filter((_, position) => position !== index).map((step) => ({ ...step, depends_on: step.depends_on.filter((item) => item !== key) }));
    edited = true;
    await tick();
    const next = steps[index] ?? steps[index - 1];
    document.getElementById(next ? `plan-step-title-${next.key}` : 'plan-step-add')?.focus();
  }

  // Edits are saved first, so approval reads the draft as shown.
  async function approve(event: SubmitEvent) {
    event.preventDefault();
    const open = session;
    if (!open) return;
    await send(async () => {
      let version = open.version;
      if (edited) {
        const saved = await invoke<PlannerIntakeDraft>('planner_update_draft', { id: open.id, patch: { steps: $state.snapshot(steps) }, expectedVersion: version });
        version = saved.version;
        session = { ...open, version, draft: { steps: saved.steps, assumptions: saved.assumptions, questions_remaining: saved.questions_remaining, evidence: saved.evidence } };
        steps = copy(saved.steps);
        edited = false;
      }
      const approval = await invoke<PlannerIntakeApproval>('planner_approve_draft', { id: open.id, expectedVersion: version });
      session = approval.session;
      made = approval.tasks;
      onapproved(approval.tasks);
      await schedule();
    });
  }

  // The tasks exist: the 일정안 stage reads the hours again (unless they were
  // just read) and, when there are any, makes candidates for the goal
  // (PHASE2-PLAN §2.8).
  async function schedule(reread = true) {
    if (reread) {
      try {
        hours = await invoke<PlannerAvailability>('planner_get_availability');
        zone = hours.time_zone;
      } catch { /* Making the plan reports a failure of its own. */ }
    }
    stage = 'schedule';
    await focusHeading();
    if (!noHours) await makePlan();
  }

  async function makePlan() {
    try {
      const horizon = planHorizon(made.map((task) => task.due_at), Date.now());
      const scope = single ? { task_ids: [single.id] } : { goal_id: goal?.id ?? session!.goal_id };
      showPlan(await invoke<PlannerPlan>('planner_create_plan', { plan: { scope, horizon } }));
    } catch (reason) {
      await planFailed(reason);
    }
  }

  // A plan made again keeps the picked way when it is still there, otherwise
  // the first candidate that can be approved.
  function showPlan(next: PlannerPlan) {
    const policy = choice?.policy;
    plan = next;
    picked = next.candidates.find((candidate) => candidate.policy === policy)?.id
      ?? next.candidates.find((candidate) => candidate.feasible)?.id ?? next.candidates[0]?.id ?? null;
  }

  async function remake() {
    showPlan(await invoke<PlannerPlan>('planner_regenerate_plan', { id: plan!.id, expectedVersion: plan!.version }));
  }

  // Hours or appointments changed since the candidates were made: they are made
  // again. The plan changed elsewhere (made again, a candidate gone): it is read
  // again, or made anew once it is gone. A broken rule is named.
  async function planFailed(reason: unknown) {
    let failure = reason;
    const code = plannerErrorCode(reason);
    if (plan && (code === 'availability_changed' || code === 'version_conflict' || code === 'not_found')) {
      try {
        if (code === 'availability_changed') await remake();
        else showPlan(await invoke<PlannerPlan>('planner_get_plan', { id: plan.id }));
        error = code === 'availability_changed' ? HOURS_CHANGED : PLAN_CHANGED;
        return;
      } catch (again) {
        failure = again;
        if (plannerErrorCode(again) === 'not_found') { plan = null; picked = null; }
      }
    }
    error = plannerError(failure);
    if (plannerErrorCode(failure) === 'constraint_violation') violations = (failure as PlannerError).violations ?? [];
  }

  async function regenerate() {
    await send(async () => {
      await remake();
      feedback = '지금 가용 시간과 약속으로 일정안을 다시 만들었습니다.';
    }, planFailed);
  }

  // Approving a candidate writes its blocks, guarded by the hours' version the candidates were made for.
  async function approvePlan(event: SubmitEvent) {
    event.preventDefault();
    const current = plan;
    const candidate = choice;
    if (!current || !candidate?.feasible) return;
    await send(async () => {
      scheduled = await invoke<PlannerPlanVersion>('planner_approve_candidate', { planId: current.id, candidateId: candidate.id, availabilityVersion: current.availability_version });
      stage = 'done';
      onscheduled();
      await focusHeading();
    }, planFailed);
  }

  // Closing before approval asks first, then cancels the session (stopping
  // the AI's call while a step waits for it); after it the tasks stay.
  async function close() {
    if ((busy && !stepOut) || closing || stopping) return;
    // Closing while the notice is read stops the read; nothing was stored.
    if (readSince !== null) {
      const running = readRequest;
      readTurn++;
      readSince = null;
      readRequest = '';
      if (running) void invoke('planner_cancel_parse', { requestId: running }).catch(() => {});
    }
    const open = session;
    if (open && (stage === 'type' || stage === 'questions' || stage === 'draft' || stage === 'interrupted') && !ended) {
      let confirmed = false;
      try { confirmed = await confirmAction('계획 세우기를 그만둘까요? 지금까지 답한 내용과 단계는 남지 않고 할 일도 만들지 않습니다.', '그만두기'); }
      catch { error = '확인 창을 열지 못해 계획 세우기를 닫지 않았습니다.'; return; }
      if (!confirmed || disposed) return;
      closing = true;
      busy = true;
      // A session left open holds no tasks, and its goal without tasks is not shown.
      try {
        const version = stepOut || open.ai_waiting ? (await invoke<PlannerIntakeSession>('planner_get_intake', { id: open.id })).version : open.version;
        turn++;
        await invoke('planner_cancel_intake', { id: open.id, expectedVersion: version });
      } catch { /* Nothing to undo. */ }
      takeover?.();
    }
    closing = true;
    dialog.close();
    if (opener?.isConnected) opener.focus();
    onclose();
  }

  // Closes the dialog for another screen; nothing is left to cancel by then.
  function leave(open: () => void) {
    closing = true;
    dialog.close();
    open();
  }
</script>

<!-- Escape cancels the dialog (asking first once a session exists); stopping it here keeps it from closing the reader behind.
     Without a user activation the browser may close it without a cancelable cancel event: it reopens and asks the same way. -->
<dialog bind:this={dialog} class="plan-flow sheet" aria-labelledby="plan-flow-title" aria-busy={busy || !ready}
  oncancel={(event) => { event.preventDefault(); void close(); }}
  onclose={() => { if (!closing && !disposed) { dialog.showModal(); void close(); } }}
  onkeydown={(event) => { if (event.key === 'Escape') event.stopPropagation(); }}>
  <header class="plan-head sheet-head">
    <h2 id="plan-flow-title">{existing ? '일정 잡기' : '계획 세우기'}</h2>
    <SheetClose disabled={busy && !waiting && readSince === null} onclick={() => void close()} />
    {#if !existing}
      <ol class="setup-steps setup-progress plan-progress" aria-label="계획 세우기 단계">
        {#each progress as [id, label], index (id)}
          {@const done = stage === 'done' || index < current}
          <li class:done class:current={index === current} aria-current={index === current ? 'step' : undefined}><span aria-hidden="true">{#if done}<Icon name="check" size={12} />{:else}{index + 1}{/if}</span>{label}</li>
        {/each}
      </ol>
    {/if}
  </header>

  {#snippet actions(primary: string, blocked = false)}
    <div class="plan-foot sheet-foot">
      <button type="button" class="button secondary small sheet-dismiss" disabled={busy} onclick={() => void close()}>닫기</button>
      <button class="button small" disabled={busy || ended || blocked}>{primary}</button>
    </div>
  {/snippet}

  {#snippet messages()}
    {#if error}<p class="archive-error" role="alert">{error}</p>{/if}
    <p class="archive-feedback" role="status" aria-live="polite">{feedback}</p>
  {/snippet}

  <!-- Hours are set in 설정 › 계획; leaving for it keeps every task made so far. -->
  {#snippet hoursNote(text: string, title = '가용 시간을 먼저 정해 주세요')}
    <section class="plan-notes plan-hours" aria-labelledby="plan-hours-title">
      <h4 id="plan-hours-title">{title}</h4>
      <p>{text}</p>
      <button type="button" class="text-button" onclick={() => leave(onsettings)}>설정 › 계획 열기</button>
    </section>
  {/snippet}

  <!-- Whether AI or the person writes the draft, while a session has no draft yet. -->
  {#snippet modeLine()}
    {#if session && !session.manual}
      <div class="plan-mode">
        <span class="plan-tag ai">AI</span>
        <p>단계를 나눌 때 AI 도우미가 초안을 만듭니다.{assistant?.host ? ` 받는 곳 ${assistant.host}` : ''}</p>
        <button type="button" class="text-button" onclick={() => void writeOwn()}>직접 쓰기로 바꾸기</button>
      </div>
    {:else if session && withAssistant}
      <div class="plan-mode">
        <span class="plan-tag">직접</span>
        <p>{fallback === 'switched' || session.error?.code === 'ai_cancelled' ? '직접 쓰기로 바꿨습니다. AI 없이 단계를 씁니다.'
          : session.error?.code === 'llm_unavailable' && assistant?.blocked ? `AI 없이 단계를 씁니다. ${blockedText[assistant.blocked]}` : 'AI 없이 단계를 씁니다.'}</p>
      </div>
    {/if}
  {/snippet}

  <!-- An AI session's notes, before its draft: those linked to the goal that allow AI are its ground. -->
  {#snippet noteRow(note: PlannerNote, action: string, act: () => void)}
    <li>
      <span class="plan-ground-title">{note.title}</span>
      <span class="plan-tag" class:ai={note.llm_allowed}>{note.llm_allowed ? 'AI에 보냄' : 'AI에 보내지 않음'}</span>
      <button type="button" class="text-button" aria-label={`‘${note.title}’ ${action}`} onkeydown={picking ? pickerKey : undefined} onclick={act}>{action}</button>
    </li>
  {/snippet}

  {#snippet groundNotes()}
    {#if session && !session.manual}
      <section class="plan-notes plan-ground" aria-labelledby="plan-ground-title">
        <h4 id="plan-ground-title">참고할 노트</h4>
        <p>붙인 노트 가운데 ‘AI에 보내기 허용’을 켠 노트만, 이 계획과 관련 있는 부분이 단계 초안을 만들 때 함께 갑니다.</p>
        {#if noteError}<p class="archive-error" role="alert">{noteError}</p>{/if}
        {#if linkedFailed}
          <p class="archive-error">붙인 노트를 불러오지 못했습니다. <button type="button" class="text-button" onclick={() => void readLinked()}>다시 시도</button></p>
        {:else if linked === null}
          <p class="muted">붙인 노트를 불러오는 중입니다…</p>
        {:else if linked.length}
          <ul class="plan-ground-list" aria-label="붙인 노트">
            {#each linked as note (note.id)}{@render noteRow(note, '떼기', () => void unlinkNote(note))}{/each}
          </ul>
          {#if linked.some((note) => !note.llm_allowed)}<p class="footnote plan-note">AI에 보내지 않는 노트는 노트 화면에서 ‘AI에 보내기 허용’을 켜야 근거로 쓰입니다.</p>{/if}
        {:else}
          <p class="muted">아직 붙인 노트가 없습니다.</p>
        {/if}
        {#if picking}
          <div class="plan-picker">
            <input id="plan-ground-search" type="search" aria-label="붙일 노트 찾기" placeholder="제목이나 내용으로 찾기" maxlength="200" bind:value={pickQuery} oninput={queueSearch} onkeydown={pickerKey} />
            {#if picks === null}
              <p class="muted">노트를 불러오는 중입니다…</p>
            {:else if offered.length}
              <ul class="plan-ground-list" aria-label="찾은 노트">
                {#each offered as note (note.id)}{@render noteRow(note, '붙이기', () => void linkNote(note))}{/each}
              </ul>
            {:else}
              <p class="muted">{pickQuery.trim() ? '찾는 노트가 없습니다.' : '붙일 노트가 없습니다. 노트 화면에서 먼저 써 주세요.'}</p>
            {/if}
            <button type="button" class="text-button" onkeydown={pickerKey} onclick={() => void closePicker()}>그만 고르기</button>
          </div>
        {:else}
          <button type="button" id="plan-ground-add" class="text-button plan-add" onclick={() => void openPicker()}><Icon name="plus" size={14} />노트 붙이기</button>
        {/if}
      </section>
    {/if}
  {/snippet}

  <!-- A field the AI 도우미 filled from the notice, as long as it stays as read. -->
  {#snippet readTag()}<span class="plan-tag ai plan-read-tag">AI가 공지에서 읽음</span>{/snippet}

  <!-- 공지에서 요건 읽기 in 정보: what the AI 도우미 read (its lists folded), why it did not, or that it may. -->
  {#snippet noticeLine()}
    {#if reading}
      {@const deadline = reading.deadline}
      {@const picked = deadline.date ? deadline.date.label || deadline.date.title : ''}
      <section class="plan-notes plan-read" aria-labelledby="plan-read-title">
        <h4 id="plan-read-title"><span class="plan-tag ai">AI</span>AI가 공지를 읽고 칸을 채웠습니다</h4>
        {#if reading.summary}<p class="plan-read-summary">{reading.summary}</p>{/if}
        <!-- The deadline is one of the dates Rhythm found, chosen by the AI: it may be wrong. -->
        <p class="plan-read-due">{deadline.state === 'picked' ? `마감은 AI가 공지에서 찾은 날짜 가운데 고른 것(‘${picked}’)이라 틀릴 수 있으니 원문에서 확인하세요.`
          : deadline.state === 'past' ? `AI가 고른 마감(‘${picked}’)이 이미 지나 마감을 비웠습니다. 원문에서 확인해 직접 넣어 주세요.`
          : deadline.state === 'refused' ? 'AI가 공지에 없는 날짜를 마감으로 골라 마감을 비웠습니다. 원문에서 확인해 직접 넣어 주세요.'
          : 'AI가 공지에서 찾은 날짜 가운데 제출 마감을 고르지 않아 마감을 비웠습니다. 원문에서 확인해 직접 넣어 주세요.'}</p>
        {#if reading.excerpt_only}<p>공지를 아직 열지 않아 공지 피드의 앞부분만 읽었습니다. 날짜는 공지 전체에서 찾은 것입니다.</p>{/if}
        {#if reading.truncated}<p>공지가 길어 앞부분만 읽었습니다.</p>{/if}
        {#if readLists.length}
          <details class="plan-read-lists">
            <summary>읽은 내용 · {readLists.map(([name, items]) => `${name} ${items.length}개`).join(' · ')}</summary>
            {#each readLists as [name, items] (name)}
              <h5>{name}</h5><ul aria-label={`공지에서 읽은 ${name}`}>{#each items as item, index (index)}<li>{item}</li>{/each}</ul>
            {/each}
          </details>
        {/if}
        <p class="footnote plan-note">AI가 읽은 내용은 제안입니다. 아래 칸에서 고칠 수 있고, 다음을 누르기 전에는 아무것도 저장하지 않습니다.</p>
      </section>
    {:else if readFailure || readSwitched}
      <section class="plan-notes plan-read" aria-labelledby="plan-read-title">
        <h4 id="plan-read-title"><span class="plan-tag">직접</span>{readSwitched ? '직접 쓰기로 바꿨습니다' : '공지를 AI로 읽지 못했습니다'}</h4>
        {#if readFailure}<p>{readFailure.message}</p>{/if}
        <p>제목과 마감은 Rhythm이 공지에서 찾은 대로 채웠습니다.</p>
        {#if readable && (readSwitched || readFailure?.again)}<button type="button" class="text-button" onclick={() => void readNotice()}>AI로 공지 읽기</button>{/if}
      </section>
    {:else if noticeId !== null && courseNotice && assistant?.ready && assistant.notice_requirements}
      <section class="plan-notes plan-read" aria-labelledby="plan-read-title">
        <h4 id="plan-read-title"><span class="plan-tag">직접</span>강의 공지는 AI에 보내지 않습니다</h4>
        <p>사이버캠퍼스 강의 공지는 개인 자료라 AI 도우미로 읽지 않고, Rhythm이 공지에서 찾은 날짜로 채웁니다.</p>
      </section>
    {:else if readable}
      <!-- Consent given here, after 계획 세우기 opened: the read waits for its own press. -->
      <section class="plan-notes plan-read" aria-labelledby="plan-read-title">
        <h4 id="plan-read-title"><span class="plan-tag ai">AI</span>AI 도우미로 공지를 읽을 수 있습니다</h4>
        <p>공지의 제목과 본문(가린 뒤), Rhythm이 공지에서 찾은 날짜를 {assistant?.host}에 보내 요건, 제출물과 마감을 채웁니다.</p>
        <button type="button" class="text-button" onclick={() => void readNotice()}>AI로 공지 읽기</button>
      </section>
    {/if}
  {/snippet}

  {#snippet madeList()}
    <ol class="plan-made" aria-label={existing ? '할 일' : '만든 할 일'}>{#each made as task (task.id)}<li>{task.title}</li>{/each}</ol>
  {/snippet}

  {#if !ready}
    <div class="plan-body sheet-body"><p class="loading" role="status">계획 세우기를 준비하는 중입니다…</p></div>
  {:else if readSince !== null}
    <!-- The AI 도우미 reads the notice: 정보 waits for it, and 직접 쓰기 or 닫기 stops the read. -->
    <div class="plan-stage" in:fade>
      <div class="plan-form">
        <div class="plan-body sheet-body">
          <h3 class="plan-title" bind:this={heading} tabindex="-1">AI가 공지를 읽고 있습니다</h3>
          <p class="plan-lede">공지의 제목과 본문(가린 뒤), Rhythm이 공지에서 찾은 날짜를 {assistant?.host ?? 'AI 도우미'}에 보내 요건, 제출물과 마감을 읽습니다. 보통 30초에서 1분쯤 걸립니다. 기다리지 않으려면 직접 쓰기로 바꿔 Rhythm이 찾은 날짜로 채울 수 있습니다.</p>
          <p class="plan-wait"><span role="timer">{elapsedLabel(readElapsed)} 지났습니다</span></p>
          {#if readElapsed >= SLOW}<p class="plan-wait-note">평소보다 오래 걸리고 있습니다. 조금 더 기다리거나 직접 쓰기로 바꿔 주세요.</p>{/if}
        </div>
        <div class="plan-foot sheet-foot">
          <button type="button" class="button secondary small sheet-dismiss" onclick={() => void close()}>닫기</button>
          <button type="button" class="button small" onclick={() => void stopReading()}>직접 쓰기로 바꾸기</button>
        </div>
      </div>
    </div>
  {:else if waiting}
    <!-- The AI writes the draft: the step's command waits; the buttons stay focusable and their handlers wait their turn. -->
    <div class="plan-stage" in:fade>
      <div class="plan-form">
        <div class="plan-body sheet-body">
          <h3 class="plan-title" bind:this={heading} tabindex="-1">AI가 단계를 나누고 있습니다</h3>
          <p class="plan-lede">보통 30초에서 1분쯤 걸립니다. 기다리지 않으려면 직접 쓰기로 바꿔 AI 없이 단계를 쓸 수 있습니다.</p>
          {@render messages()}
          <p class="plan-wait"><span role="timer">{elapsedLabel(elapsed)} 지났습니다</span></p>
          {#if elapsed >= SLOW}<p class="plan-wait-note">평소보다 오래 걸리고 있습니다. 조금 더 기다리거나 직접 쓰기로 바꿔 주세요.</p>{/if}
          {#if stopping}<p class="loading" role="status">AI를 멈추는 중입니다…</p>{/if}
        </div>
        <div class="plan-foot sheet-foot">
          <button type="button" class="button secondary small sheet-dismiss" onclick={() => void close()}>닫기</button>
          <button type="button" class="button small" onclick={() => void writeOwn()}>직접 쓰기로 바꾸기</button>
        </div>
      </div>
    </div>
  {:else}
  {#key stage}
  <div class="plan-stage" in:fade>
    {#if stage === 'info'}
      <form class="plan-form" novalidate onsubmit={start}>
        <div class="plan-body sheet-body">
          <h3 class="plan-title" bind:this={heading} tabindex="-1">무엇을 계획할까요?</h3>
          <p class="plan-lede">제목과 마감을 확인해 주세요. 다음을 누르기 전에는 아무것도 저장하지 않습니다.</p>
          {@render messages()}
          {#if noHours}{@render hoursNote('단계를 승인하면 할 일은 만들지만, 주간 가용 시간이 없으면 일정안은 만들지 못합니다.')}{/if}
          {@render noticeLine()}
          {#if withAssistant && assistant}
            <section class="plan-notes plan-ai" aria-labelledby="plan-mode-title">
              {#if assistant.ready}
                <h4 id="plan-mode-title" tabindex="-1"><span class="plan-tag ai">AI</span>AI 도우미가 단계 초안을 만듭니다</h4>
                <p>질문에 답하면 적은 내용을 {assistant.host}에 보내 단계 초안을 받습니다. 초안은 제안이니 확인하고 고쳐서 승인해 주세요. 언제든 직접 쓰기로 바꿀 수 있습니다.</p>
              {:else if assistant.blocked === 'no_consent'}
                <h4 id="plan-mode-title" tabindex="-1"><span class="plan-tag">직접</span>동의하면 AI 도우미가 단계를 나눕니다</h4>
                <p>보내는 내용에 아직 동의하지 않아 지금은 AI 없이 단계를 씁니다.</p>
                <button type="button" class="text-button" onclick={() => consenting = true}>내용 보고 동의</button>
              {:else}
                <h4 id="plan-mode-title" tabindex="-1"><span class="plan-tag">직접</span>AI 없이 단계를 씁니다</h4>
                {#if assistant.blocked}<p>{blockedText[assistant.blocked]}</p>{/if}
                {#if onassistant}<button type="button" class="text-button" onclick={() => leave(onassistant)}>설정 › AI 도우미 열기</button>{/if}
              {/if}
            </section>
          {/if}
          <label class="plan-field"><span class="field-label">제목</span><input id="plan-title" bind:value={info.title} maxlength="200" required placeholder="예: 기말 보고서 쓰기" /></label>
          <div class="plan-row">
            <label class="plan-field"><span class="field-label" class:plan-tagged={readDue}>마감 날짜 (선택){#if readDue}{' '}{@render readTag()}{/if}</span><input type="date" value={info.date} oninput={(event) => { info.date = event.currentTarget.value; if (!info.date) info.time = null; }} /></label>
            <div class="plan-field"><span class="field-label" aria-hidden="true">시간 (선택)</span><TimeField value={info.time} label="시간 (선택)" optional disabled={!info.date} onchange={(time) => info.time = time} /></div>
          </div>
          <label class="plan-field"><span class="field-label" class:plan-tagged={readDeliverable}>결과물 (선택){#if readDeliverable}{' '}{@render readTag()}{/if}</span><textarea bind:value={info.deliverable} maxlength="2000" rows="2" placeholder="예: A4 5쪽 보고서"></textarea></label>
          {#if described}<label class="plan-field"><span class="field-label" class:plan-tagged={readDescription}>설명 (선택){#if readDescription}{' '}{@render readTag()}{/if}</span><textarea bind:value={info.description} maxlength="4000" rows="5"></textarea></label>{/if}
        </div>
        {@render actions(busy ? '시작하는 중…' : '다음', !info.title.trim())}
      </form>
    {:else if stage === 'type' && session}
      {@const template = proposed ? templates[proposed] : null}
      <form class="plan-form" novalidate onsubmit={(event) => { event.preventDefault(); void confirmType(true); }}>
        <div class="plan-body sheet-body">
          <h3 class="plan-title" bind:this={heading} tabindex="-1">전에 저장한 틀과 비슷합니다</h3>
          <p class="plan-lede">{template ? `‘${template.name}’ 틀과 ${Math.round((session.detected_type?.confidence ?? 0) * 100)}% 비슷합니다. 이 틀처럼 단계를 나눌까요?`
            : template === null ? '비슷한 틀을 찾았지만 그사이 지워져 읽지 못했습니다. 새로 나눠 주세요.' : '비슷한 틀을 불러오는 중입니다…'}</p>
          {@render messages()}
          {@render modeLine()}
          {#if template}
            <ol class="plan-made" aria-label={`‘${template.name}’ 틀의 단계`}>
              {#each template.steps as step (step.key)}<li>{step.title}<span class="muted">{' · '}{KIND_NAMES[step.kind]} · {durationLabel(step.estimate.p50_minutes)}</span></li>{/each}
            </ol>
            <p class="footnote plan-note">{session.manual ? '이 틀로 나누면 이 단계로 초안을 시작합니다.' : '이 틀로 나누면 AI 도우미가 이 틀을 참고해 초안을 만듭니다.'} 모르는 것이 남아 있으면 먼저 몇 가지를 묻고, 단계는 승인하기 전에 고칠 수 있습니다.</p>
          {/if}
          {@render groundNotes()}
        </div>
        <div class="plan-foot sheet-foot">
          <button type="button" class="button secondary small sheet-dismiss" disabled={busy} onclick={() => void close()}>닫기</button>
          <span class="plan-foot-end">
            <button type="button" class="button secondary small" disabled={busy || ended} onclick={() => void confirmType(false)}>새로 나누기</button>
            <button class="button small" disabled={busy || ended || !template}>{busy ? '보내는 중…' : '이 틀로 나누기'}</button>
          </span>
        </div>
      </form>
    {:else if stage === 'questions' && session}
      <form class="plan-form" novalidate onsubmit={answer}>
        <div class="plan-body sheet-body">
          <h3 class="plan-title" bind:this={heading} tabindex="-1">몇 가지를 알려 주세요</h3>
          <p class="plan-lede">비워 둔 질문은 건너뛰고, 모름을 고르면 넉넉하게 잡습니다.</p>
          {@render messages()}
          {@render modeLine()}
          {#if session.assumptions.length}
            <section class="plan-notes" aria-labelledby="plan-assumed">
              <h4 id="plan-assumed">이렇게 잡았습니다</h4>
              <ul>{#each session.assumptions as assumption (assumption.field)}<li>{LABELS[assumption.field]}: {assumption.value}</li>{/each}</ul>
            </section>
          {/if}
          {#if session.questions.length}
            <ol class="plan-questions">
              {#each session.questions as question (question.field)}
                {@const field = question.field}
                {@const id = `plan-answer-${field}`}
                {@const off = busy || Boolean(unknown[field])}
                <li class="plan-question">
                  <label class="plan-prompt" for={id}>{question.prompt}</label>
                  <div class="plan-answer">
                    {#if field === 'due_at'}
                      <input {id} type="date" disabled={off} value={answerDate} oninput={(event) => { answerDate = event.currentTarget.value; if (!answerDate) answerTime = null; }} />
                      <TimeField value={answerTime} label="마감 시간 (선택)" optional disabled={off || !answerDate} onchange={(time) => answerTime = time} />
                    {:else if CHOICES[field]}
                      <select {id} disabled={off} bind:value={values[field]}>
                        <option value="">고르지 않음</option>
                        {#each CHOICES[field] ?? [] as [value, text] (value)}<option {value}>{text}</option>{/each}
                      </select>
                    {:else}
                      <textarea {id} disabled={off} bind:value={values[field]} maxlength="2000" rows="2"></textarea>
                    {/if}
                    {#if question.choices.includes('idk')}<label class="plan-idk"><input type="checkbox" checked={Boolean(unknown[field])} disabled={busy} aria-label={`${LABELS[field]} 모름`} onchange={(event) => unknown[field] = event.currentTarget.checked} /><span aria-hidden="true">모름</span></label>{/if}
                  </div>
                  {#if field === 'due_at'}<p class="footnote plan-note">시간을 고르지 않으면 그날 {wallTime(DAY_END, clock.format)}로 잡습니다.</p>{/if}
                </li>
              {/each}
            </ol>
          {:else}
            <p class="muted">더 물어볼 것이 없습니다. 다음을 누르면 단계를 나눕니다.</p>
          {/if}
          {@render groundNotes()}
        </div>
        {@render actions(busy ? '보내는 중…' : '다음')}
      </form>
    {:else if stage === 'draft' && session}
      <form class="plan-form" novalidate onsubmit={approve}>
        <div class="plan-body sheet-body">
          <h3 class="plan-title" bind:this={heading} tabindex="-1">단계를 확인해 주세요</h3>
          <p class="plan-lede">이름과 시간을 고치고 단계를 더하거나 뺄 수 있습니다. 승인하면 단계마다 할 일을 만듭니다.</p>
          {@render messages()}
          {#if !session.manual || session.template_id || withAssistant}
            <!-- Where the draft came from: the AI's suggestion, a saved 틀's steps or the fixed outline. -->
            <p class="plan-mode plan-origin">
              {#if !session.manual}
                <span class="plan-tag ai">AI 초안</span><span>AI 도우미가 만든 제안입니다{confirmed ? ` (‘${confirmed.name}’ 틀 참고)` : ''}. 단계와 시간을 확인하고 내 일에 맞게 고쳐 주세요.</span>
              {:else if session.template_id && confirmed !== null}
                <span class="plan-tag">틀</span><span>{fallback === 'failed' ? 'AI가 초안을 만들지 못해 ' : ''}{confirmed ? `‘${confirmed.name}’ 틀` : '저장한 틀'}의 단계로 시작합니다. 이번 일에 맞게 고쳐 주세요.</span>
              {:else}
                <span class="plan-tag">직접</span><span>{fallback === 'failed' ? 'AI가 초안을 만들지 못해 기본 단계로 시작합니다.'
                  : fallback === 'switched' || session.error?.code === 'ai_cancelled' ? '직접 쓰기로 바꿔 기본 단계로 시작합니다.' : '기본 단계로 시작합니다.'} 내 일에 맞게 고쳐 주세요.</span>
              {/if}
            </p>
          {/if}
          {#if session.draft?.assumptions.length}
            <section class="plan-notes" aria-labelledby="plan-assumptions">
              <h4 id="plan-assumptions">가정</h4>
              <ul>{#each session.draft.assumptions as line, index (index)}<li>{line}</li>{/each}</ul>
            </section>
          {/if}
          {#if session.draft?.questions_remaining.length}
            <section class="plan-notes" aria-labelledby="plan-remaining">
              <h4 id="plan-remaining">확인할 것</h4>
              <ul>{#each session.draft.questions_remaining as line, index (index)}<li>{line}</li>{/each}</ul>
            </section>
          {/if}
          <p class="plan-total"><span>{steps.length}단계</span><strong>{durationLabel(totals.usual)}</strong><span class="muted">넉넉히 {durationLabel(totals.cautious)}</span>
            <Hint label="단계 규칙">단계는 3개에서 12개까지 두고, 한 단계는 보통 240분 안으로 잡습니다. 마감 전에 검토나 여유 단계가 하나 이상 있어야 할 일로 만들 수 있습니다.</Hint></p>
          <div class="plan-columns" aria-hidden="true"><span></span><span>단계 이름</span><span>종류</span><span>보통 (분)</span><span>넉넉히 (분)</span><span></span></div>
          <ol class="plan-steps">
            {#each steps as step, index (step.key)}
              {@const number = index + 1}
              {@const own = issues.filter((issue) => issueOf(issue, step, index))}
              <li class="plan-step" class:invalid={own.length}>
                <div class="plan-step-row">
                  <span class="plan-step-number" aria-hidden="true">{number}</span>
                  <input id={`plan-step-title-${step.key}`} value={step.title} maxlength="120" disabled={busy} aria-label={`${number}단계 이름`} oninput={(event) => patch(index, { title: event.currentTarget.value })} />
                  <!-- The cell labels show only in a narrow window, where the column heads are gone. -->
                  <label class="plan-cell plan-kind"><span class="plan-cell-label" aria-hidden="true">종류</span><select value={step.kind} disabled={busy} aria-label={`${number}단계 종류`} onchange={(event) => patch(index, { kind: event.currentTarget.value as PlannerDraftStep['kind'] })}>
                    {#each KINDS as [kind, label] (kind)}<option value={kind}>{label}</option>{/each}
                  </select></label>
                  <label class="plan-cell plan-usual"><span class="plan-cell-label" aria-hidden="true">보통 (분)</span><input type="number" min="5" max="2400" step="5" inputmode="numeric" value={step.estimate.p50_minutes} disabled={busy} aria-label={`${number}단계 보통 걸리는 시간 (분)`} oninput={(event) => setMinutes(index, 'p50_minutes', event.currentTarget.value)} /></label>
                  <label class="plan-cell plan-cautious"><span class="plan-cell-label" aria-hidden="true">넉넉히 (분)</span><input type="number" min="5" max="4800" step="5" inputmode="numeric" value={step.estimate.p90_minutes} disabled={busy} aria-label={`${number}단계 넉넉히 잡은 시간 (분)`} oninput={(event) => setMinutes(index, 'p90_minutes', event.currentTarget.value)} /></label>
                  <span class="plan-step-buttons">
                    <button type="button" class="text-button" aria-expanded={Boolean(details[step.key])} aria-controls={`plan-step-details-${step.key}`} aria-label={`${number}단계 자세히`} onclick={() => details[step.key] = !details[step.key]}>자세히</button>
                    <button type="button" class="text-button danger" disabled={busy || steps.length <= MIN_STEPS} aria-label={`${number}단계 빼기`} onclick={() => void removeStep(index)}>빼기</button>
                  </span>
                </div>
                {#if details[step.key]}
                  <div class="plan-step-details" id={`plan-step-details-${step.key}`}>
                    <label class="plan-field"><span class="field-label">결과물</span><input value={step.deliverable} maxlength="300" disabled={busy} oninput={(event) => patch(index, { deliverable: event.currentTarget.value })} /></label>
                    <label class="plan-field"><span class="field-label">끝났다고 볼 기준</span><input value={step.done_criteria} maxlength="300" disabled={busy} oninput={(event) => patch(index, { done_criteria: event.currentTarget.value })} /></label>
                    {#if steps.length > 1}
                      <fieldset class="plan-depends">
                        <legend class="field-label">먼저 끝낼 단계</legend>
                        {#each steps as other, position (other.key)}
                          {#if other.key !== step.key}<label><input type="checkbox" checked={step.depends_on.includes(other.key)} disabled={busy} onchange={() => toggleDependency(index, other.key)} />{position + 1}단계 · {other.title || '이름 없음'}</label>{/if}
                        {/each}
                      </fieldset>
                    {/if}
                    <label class="plan-check"><input type="checkbox" checked={step.splittable} disabled={busy} onchange={(event) => patch(index, { splittable: event.currentTarget.checked })} />여러 번에 나눠서 해도 됨</label>
                  </div>
                {/if}
                {#each own as issue, position (position)}<p class="archive-error plan-issue" role="alert">{issue.message}</p>{/each}
              </li>
            {/each}
          </ol>
          {#each general as issue, position (position)}<p class="archive-error plan-issue" role="alert">{issue.message}</p>{/each}
          <button type="button" id="plan-step-add" class="text-button plan-add" disabled={busy || steps.length >= MAX_STEPS} onclick={() => void addStep()}><Icon name="plus" size={14} />단계 추가</button>
          {#if evidence.length}
            <!-- The note material is quoted as text, never acted on. -->
            <section class="plan-notes plan-evidence" aria-labelledby="plan-evidence-title">
              <h4 id="plan-evidence-title">노트 근거</h4>
              <p>AI가 이 초안을 만들 때 참고한 노트 부분입니다. 사실은 노트에 적힌 내용, 추론은 AI가 노트를 보고 짐작한 내용입니다.</p>
              <ol class="plan-evidence-list" aria-label="노트 근거 목록">
                {#each evidence as item, index (index)}
                  {@const note = cited[item.note_id]}
                  {@const keys = item.step_keys.map(stepLabel).filter((label) => label !== null)}
                  <li>
                    <p class="plan-evidence-statement"><span class="plan-tag" class:ai={item.kind === 'inference'}>{item.kind === 'fact' ? '사실' : '추론'}</span><span>{item.statement}</span></p>
                    <p class="plan-evidence-meta">{note ? `‘${note.title}’ 노트` : note === null ? '지웠거나 찾을 수 없는 노트' : '노트를 불러오는 중…'} · {sectionLabel(item)} · {instantLabel(item.note_updated_at, zone, clock.format)} 기준{#if note && Date.parse(note.updated_at) > Date.parse(item.note_updated_at)}<strong class="plan-evidence-changed">{' · '}그 뒤 노트가 바뀜</strong>{/if}</p>
                    <p class="plan-evidence-meta">{keys.length ? `관련 단계: ${keys.join(', ')}` : '관련 단계 없음'}</p>
                  </li>
                {/each}
              </ol>
            </section>
          {/if}
        </div>
        {@render actions(busy ? '할 일을 만드는 중…' : '승인하고 할 일 만들기')}
      </form>
    {:else if stage === 'interrupted' && session}
      <div class="plan-form">
        <div class="plan-body sheet-body">
          <h3 class="plan-title" bind:this={heading} tabindex="-1">AI가 단계를 나누다 멈췄습니다</h3>
          <p class="plan-lede">백업, 복원, 업데이트나 앱 종료로 AI 도우미의 작업이 끊겼습니다. 다시 시도하면 AI에 다시 보내고 그만큼 예산을 씁니다. 직접 쓰기로 바꾸면 AI 없이 단계를 씁니다.</p>
          {@render messages()}
        </div>
        <div class="plan-foot sheet-foot">
          <button type="button" class="button secondary small sheet-dismiss" onclick={() => void close()}>닫기</button>
          <span class="plan-foot-end">
            <button type="button" class="button secondary small" onclick={() => void writeOwn()}>직접 쓰기로 바꾸기</button>
            <button type="button" class="button small" onclick={() => void retry()}>다시 시도</button>
          </span>
        </div>
      </div>
    {:else if stage === 'schedule' && noHours}
      <div class="plan-form">
        <div class="plan-body sheet-body">
          {#if single}
            <h3 class="plan-title" bind:this={heading} tabindex="-1">일정을 잡지 못했습니다</h3>
            <p class="plan-lede">‘{single.title}’ 할 일은 그대로 있습니다.</p>
          {:else if goal}
            <h3 class="plan-title" bind:this={heading} tabindex="-1">일정을 잡지 못했습니다</h3>
            <p class="plan-lede">‘{goal.title}’의 할 일 {made.length}개는 그대로 있습니다.</p>
          {:else}
            <h3 class="plan-title" bind:this={heading} tabindex="-1">할 일 {made.length}개를 만들었습니다</h3>
            <p class="plan-lede">할 일 페이지의 ‘{session?.input.title}’ 묶음에서 단계 순서대로 볼 수 있습니다.</p>
          {/if}
          {@render madeList()}
          {@render hoursNote(`주간 가용 시간이 없어 일정안을 만들지 못했습니다. ${kept}`)}
        </div>
        <div class="plan-foot sheet-foot">
          <button type="button" class="button secondary small sheet-dismiss" onclick={() => void close()}>닫기</button>
          {#if !existing}<button type="button" class="button small" onclick={() => leave(ontodos)}>할 일에서 보기</button>{/if}
        </div>
      </div>
    {:else if stage === 'schedule'}
      <form class="plan-form" novalidate onsubmit={approvePlan}>
        <div class="plan-body sheet-body">
          <h3 class="plan-title" bind:this={heading} tabindex="-1">일정안을 골라 주세요</h3>
          <p class="plan-lede">{single ? `‘${single.title}’ 할 일로 일정안을 만듭니다.${made.length > 1 ? ` 먼저 끝내야 할 할 일 ${made.length - 1}개도 함께 잡습니다.` : ''}` : goal ? `‘${goal.title}’의 남은 할 일 ${made.length}개로 일정안을 만듭니다.` : `할 일 ${made.length}개를 만들었습니다.`} 일정안 하나를 확정하면 그 시간에 블록을 잡습니다. 지금 닫으면 할 일만 남습니다.</p>
          {@render messages()}
          {#if violations.length}
            <ul class="plan-violations" aria-label="맞지 않는 규칙">
              {#each violations as violation, index (index)}<li>{violationText(violation, { zone: plan?.time_zone ?? zone, format: clock.format, title: (id) => titles[id] })}</li>{/each}
            </ul>
          {/if}
          {#if plan}
            {#if shortage > 0}
              {@render hoursNote(`어느 일정안에도 모든 단계를 넣을 수 없습니다. 설정 › 계획에서 가용 시간을 늘려 주세요. ${kept}`, `가용 시간이 ${spanLabel(shortage)} 모자랍니다`)}
            {/if}
            <PlanCandidates {plan} {picked} {titles} due={made.some((task) => task.due_at !== null)} disabled={busy} onpick={(id) => picked = id} />
            {#if choice && !choice.feasible && !shortage}
              <p class="plan-blocked">{approvable ? '이 일정안은 그대로 확정할 수 없습니다. 확정할 수 있는 다른 일정안을 골라 주세요.' : `어느 일정안도 그대로 확정할 수 없습니다. ${kept}`}</p>
            {/if}
            <button type="button" class="text-button plan-remake" disabled={busy} onclick={() => void regenerate()}><Icon name="refresh" size={14} />일정안 다시 만들기</button>
          {:else if busy}
            <p class="loading" role="status">일정안을 만드는 중입니다…</p>
          {/if}
        </div>
        <div class="plan-foot sheet-foot">
          <button type="button" class="button secondary small sheet-dismiss" disabled={busy} onclick={() => void close()}>닫기</button>
          {#if plan}
            <button class="button small" disabled={busy || !choice?.feasible}>{busy ? '확정하는 중…' : '이 일정으로 확정'}</button>
          {:else}
            <button type="button" class="button small" disabled={busy} onclick={() => void send(makePlan)}>{busy ? '만드는 중…' : '다시 시도'}</button>
          {/if}
        </div>
      </form>
    {:else if stage === 'done'}
      <div class="plan-form">
        <div class="plan-body sheet-body">
          <h3 class="plan-title" bind:this={heading} tabindex="-1">일정을 확정했습니다</h3>
          <p class="plan-lede">‘{choice ? policies[choice.policy]?.label ?? '' : ''}’ 일정안으로 블록 {scheduled?.blocks.length ?? 0}개를 잡았습니다.{#if first}{' '}첫 블록은 {instantLabel(first.start_at, plan?.time_zone ?? zone, clock.format)}에 시작합니다.{/if}</p>
          {@render madeList()}
        </div>
        <div class="plan-foot sheet-foot">
          <button type="button" class="button secondary small sheet-dismiss" onclick={() => void close()}>닫기</button>
          <span class="plan-foot-end">
            <button type="button" class="button secondary small" onclick={() => leave(ontodos)}>할 일에서 보기</button>
            <button type="button" class="button small" onclick={() => leave(ontoday)}>오늘에서 보기</button>
          </span>
        </div>
      </div>
    {/if}
  </div>
  {/key}
  {/if}
</dialog>

{#if consenting && assistant}
  <AssistantConsentDialog status={assistant} onclose={(outcome) => void consented(outcome)} />
{/if}

<style>
  .plan-flow { width: min(680px, calc(100vw - 32px)); max-width: none; max-height: calc(100vh - 48px); margin: auto; padding: 0; border: 1px solid var(--line-strong); border-radius: 10px; background: var(--surface); color: var(--text); box-shadow: 0 10px 32px rgb(0 0 0 / .14), 0 1px 3px rgb(0 0 0 / .08); }
  :global(:root[data-theme=dark]) .plan-flow { box-shadow: 0 10px 32px rgb(0 0 0 / .45), 0 1px 3px rgb(0 0 0 / .3); }
  .plan-flow[open] { display: flex; flex-direction: column; }
  .plan-flow::backdrop { background: rgb(0 0 0 / .28); }
  .plan-head { display: grid; gap: 12px; padding: 18px 22px 14px; border-bottom: 1px solid var(--line); }
  .plan-head h2 { font-size: 17px; font-weight: 700; }
  .plan-progress { margin: 0; }
  /* An auto basis: with a 0% one WebKitGTK sizes the auto-height dialog from it and collapses the stage. */
  .plan-stage, .plan-form { display: flex; flex-direction: column; min-height: 0; flex: 1 1 auto; }
  .plan-body { display: grid; gap: 12px; align-content: start; min-height: 0; overflow-y: auto; padding: 16px 22px; }
  .plan-title { font-size: 15px; font-weight: 650; }
  .plan-title:focus { outline: none; }
  .plan-lede { margin-top: -8px; font-size: 12.5px; color: var(--secondary); line-height: 1.6; word-break: keep-all; }
  .plan-body .archive-feedback:empty { display: none; }
  .plan-foot { display: flex; justify-content: space-between; gap: 8px; padding: 12px 22px; border-top: 1px solid var(--line); }
  .plan-row { display: flex; flex-wrap: wrap; gap: 8px 12px; align-items: flex-end; }
  .plan-field { display: grid; gap: 4px; min-width: 0; }
  .plan-field .field-label { margin: 0; color: var(--secondary); }
  .plan-field input, .plan-field textarea, .plan-answer select, .plan-answer textarea, .plan-answer input[type=date], .plan-step-row input, .plan-step-row select {
    width: 100%; min-width: 0; font: inherit; font-size: 13px; color: var(--text); background: var(--field); border: 1px solid var(--line-strong); border-radius: 6px; padding: 4px 8px;
  }
  .plan-field textarea, .plan-answer textarea { min-height: 52px; padding: 6px 8px; line-height: 1.6; }
  .plan-row .plan-field:first-child input { width: auto; }
  .plan-notes { padding: 10px 12px; border: 1px solid var(--line); border-radius: 8px; background: var(--pane); font-size: 12.5px; color: var(--text-2); }
  .plan-notes h4 { font-size: 12px; font-weight: 650; color: var(--secondary); margin-bottom: 4px; }
  .plan-notes ul { display: grid; gap: 2px; padding-left: 16px; list-style: disc; }
  .plan-questions { display: grid; gap: 14px; }
  .plan-question { display: grid; gap: 6px; }
  .plan-prompt { font-size: 13px; font-weight: 550; line-height: 1.5; }
  .plan-answer { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 10px; }
  .plan-answer select, .plan-answer input[type=date] { width: auto; }
  .plan-answer textarea { flex: 1 1 320px; }
  .plan-idk, .plan-check, .plan-depends label { display: inline-flex; align-items: center; gap: 5px; font-size: 12.5px; color: var(--secondary); }
  .plan-note { margin: 0; }
  .plan-total { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 10px; font-size: 12.5px; color: var(--secondary); font-variant-numeric: tabular-nums; }
  .plan-total strong { font-size: 15px; font-weight: 650; color: var(--text); }
  .plan-columns, .plan-step-row { display: grid; grid-template-columns: 20px minmax(0, 1fr) 76px 72px 72px auto; gap: 6px; align-items: center; }
  .plan-columns { font-size: 11.5px; color: var(--muted); }
  .plan-steps { display: grid; gap: 6px; }
  .plan-step { display: grid; gap: 6px; }
  .plan-step.invalid .plan-step-row > input { border-color: var(--danger); }
  .plan-step-number { font-size: 12px; color: var(--secondary); text-align: right; font-variant-numeric: tabular-nums; }
  .plan-step-row input[type=number] { font-variant-numeric: tabular-nums; }
  .plan-cell { display: grid; gap: 2px; min-width: 0; }
  .plan-cell-label { display: none; font-size: 11.5px; color: var(--muted); }
  .plan-step-buttons { display: flex; gap: 2px; }
  .plan-step-details { display: grid; gap: 8px; margin-left: 26px; padding: 10px 12px; border: 1px solid var(--line); border-radius: 8px; }
  .plan-depends { display: flex; flex-wrap: wrap; gap: 4px 12px; border: 0; padding: 0; margin: 0; }
  .plan-depends legend { width: 100%; margin-bottom: 2px; color: var(--secondary); }
  .plan-issue { margin: 0 0 0 26px; }
  .plan-add { justify-self: start; display: inline-flex; align-items: center; gap: 4px; }
  .plan-made { display: grid; gap: 4px; padding-left: 20px; list-style: decimal; font-size: 13px; }
  .plan-hours { display: grid; gap: 4px; justify-items: start; }
  .plan-hours h4 { margin: 0; color: var(--text); }
  .plan-hours p { line-height: 1.55; word-break: keep-all; }
  .plan-violations { display: grid; gap: 2px; margin-top: -6px; padding-left: 16px; list-style: disc; font-size: 12.5px; color: var(--danger); line-height: 1.55; }
  .plan-blocked { font-size: 12.5px; color: var(--danger); line-height: 1.55; word-break: keep-all; }
  .plan-remake { justify-self: start; display: inline-flex; align-items: center; gap: 4px; }
  .plan-foot-end { display: flex; gap: 8px; }
  .plan-mode { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 8px; font-size: 12.5px; color: var(--secondary); line-height: 1.55; word-break: keep-all; }
  .plan-mode > p, .plan-mode > span:not(.plan-tag) { flex: 1 1 240px; min-width: 0; }
  .plan-origin { margin-top: -4px; }
  .plan-tag { display: inline-flex; align-items: center; flex-shrink: 0; padding: 0 8px; border: 1px solid var(--line-strong); border-radius: 13px; font-size: 11.5px; font-weight: 600; line-height: 18px; color: var(--secondary); white-space: nowrap; }
  .plan-tag.ai { color: var(--accent); border-color: var(--accent); background: var(--soft); }
  .plan-ai, .plan-ground, .plan-evidence { display: grid; gap: 6px; justify-items: start; }
  .plan-ai h4 { display: flex; align-items: center; gap: 6px; margin: 0; color: var(--text); }
  .plan-ai h4:focus { outline: none; }
  .plan-ai p, .plan-ground p, .plan-evidence p { line-height: 1.55; word-break: keep-all; }
  .plan-ground h4, .plan-evidence h4 { margin: 0; color: var(--text); }
  .plan-notes .plan-ground-list { display: grid; gap: 4px; width: 100%; padding: 0; list-style: none; }
  .plan-ground-list li { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 8px; }
  .plan-ground-title { flex: 1 1 160px; min-width: 0; overflow-wrap: anywhere; color: var(--text); }
  .plan-picker { display: grid; gap: 6px; width: 100%; padding: 8px 10px; border: 1px solid var(--line); border-radius: 8px; background: var(--surface); }
  .plan-picker input { min-width: 0; font: inherit; font-size: 13px; color: var(--text); background: var(--field); border: 1px solid var(--line-strong); border-radius: 6px; padding: 4px 8px; }
  .plan-picker > .text-button { justify-self: start; }
  .plan-wait { font-size: 22px; font-weight: 650; font-variant-numeric: tabular-nums; }
  .plan-wait-note { font-size: 12.5px; color: var(--secondary); line-height: 1.55; word-break: keep-all; }
  .plan-evidence-list { display: grid; gap: 10px; width: 100%; padding: 0; list-style: none; }
  .plan-evidence-list li { display: grid; gap: 2px; }
  .plan-evidence-statement { display: flex; gap: 6px; align-items: baseline; color: var(--text); overflow-wrap: anywhere; }
  .plan-evidence-meta { font-size: 12px; color: var(--secondary); }
  .plan-evidence-changed { font-weight: 600; color: var(--text); }
  /* 공지에서 요건 읽기: what the AI read, and the fields it filled. */
  .plan-read { display: grid; gap: 6px; justify-items: start; }
  .plan-read h4 { display: flex; align-items: center; gap: 6px; margin: 0; color: var(--text); }
  .plan-read p { line-height: 1.55; word-break: keep-all; overflow-wrap: anywhere; }
  .plan-read-summary { color: var(--text); white-space: pre-line; }
  .plan-read-due { font-weight: 600; color: var(--text); }
  .plan-read-lists { display: grid; gap: 4px; width: 100%; }
  .plan-read-lists summary { cursor: pointer; color: var(--secondary); font-weight: 600; }
  .plan-read-lists h5 { margin-top: 4px; font-size: 12px; font-weight: 650; color: var(--secondary); }
  .plan-read-lists li { overflow-wrap: anywhere; }
  .plan-field .field-label.plan-tagged { display: flex; flex-wrap: wrap; align-items: center; gap: 2px 6px; }
  .plan-read-tag { font-weight: 600; }
  @media (max-width: 640px) {
    .plan-head, .plan-body, .plan-foot { padding-left: 16px; padding-right: 16px; }
    .plan-columns { display: none; }
    .plan-step-row { grid-template-columns: 20px repeat(3, minmax(0, 1fr)); align-items: end; }
    .plan-step-number { align-self: center; }
    .plan-step-row > input { grid-column: 2 / 5; }
    .plan-kind { grid-column: 2; }
    .plan-usual { grid-column: 3; }
    .plan-cautious { grid-column: 4; }
    .plan-cell-label { display: block; }
    .plan-step-buttons { grid-column: 2 / 5; justify-content: flex-start; }
    .plan-step-details, .plan-issue { margin-left: 0; }
  }
  /* The phone's sheet (app.css): text two steps up, and a step's fields wrapped under its name as below 640 px. */
  :global(:root[data-form=phone]) .plan-title { font-size: 17px; }
  :global(:root[data-form=phone]) .plan-lede,
  :global(:root[data-form=phone]) .plan-notes,
  :global(:root[data-form=phone]) .plan-idk,
  :global(:root[data-form=phone]) .plan-check,
  :global(:root[data-form=phone]) .plan-depends label,
  :global(:root[data-form=phone]) .plan-total,
  :global(:root[data-form=phone]) .plan-violations,
  :global(:root[data-form=phone]) .plan-blocked,
  :global(:root[data-form=phone]) .plan-mode,
  :global(:root[data-form=phone]) .plan-wait-note { font-size: 14px; }
  :global(:root[data-form=phone]) .plan-notes h4 { font-size: 13.5px; }
  :global(:root[data-form=phone]) .plan-prompt,
  :global(:root[data-form=phone]) .plan-made { font-size: 15px; }
  :global(:root[data-form=phone]) .plan-total strong { font-size: 17px; }
  :global(:root[data-form=phone]) .plan-step-number { font-size: 14px; }
  :global(:root[data-form=phone]) .plan-cell-label,
  :global(:root[data-form=phone]) .plan-evidence-meta,
  :global(:root[data-form=phone]) .plan-read-lists h5 { font-size: 13px; }
  :global(:root[data-form=phone]) .plan-tag { font-size: 13px; line-height: 22px; }
  :global(:root[data-form=phone]) .plan-wait { font-size: 28px; }
  /* 모름, a dependency and the like are whole rows a thumb can hit. */
  :global(:root[data-form=phone]) .plan-idk,
  :global(:root[data-form=phone]) .plan-depends label { min-height: 44px; gap: 8px; }
  :global(:root[data-form=phone]) .plan-columns { display: none; }
  :global(:root[data-form=phone]) .plan-step-row { grid-template-columns: 24px repeat(3, minmax(0, 1fr)); align-items: end; }
  :global(:root[data-form=phone]) .plan-step-number { align-self: center; }
  :global(:root[data-form=phone]) .plan-step-row > input { grid-column: 2 / 5; }
  :global(:root[data-form=phone]) .plan-kind { grid-column: 2; }
  :global(:root[data-form=phone]) .plan-usual { grid-column: 3; }
  :global(:root[data-form=phone]) .plan-cautious { grid-column: 4; }
  :global(:root[data-form=phone]) .plan-cell-label { display: block; }
  :global(:root[data-form=phone]) .plan-step-buttons { grid-column: 2 / 5; justify-content: flex-start; gap: 12px; }
  :global(:root[data-form=phone]) .plan-step-buttons .text-button { min-width: 44px; }
  :global(:root[data-form=phone]) .plan-step-details,
  :global(:root[data-form=phone]) .plan-issue { margin-left: 0; }
</style>
