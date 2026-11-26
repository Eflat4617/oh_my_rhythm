<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import { invoke, isTauri } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import { onBackButtonPress } from '@tauri-apps/api/app';
  import Icon from './lib/Icon.svelte';
  import ArchiveView from './lib/ArchiveView.svelte';
  import SourceSettings from './lib/SourceSettings.svelte';
  import FeedSettings from './lib/FeedSettings.svelte';
  import AiSettings from './lib/AiSettings.svelte';
  import PersonalizationSettings from './lib/PersonalizationSettings.svelte';
  import BackupSettings from './lib/BackupSettings.svelte';
  import UpdaterSettings from './lib/UpdaterSettings.svelte';
  import ProactiveSettings from './lib/ProactiveSettings.svelte';
  import CybercampusTasks from './lib/CybercampusTasks.svelte';
  import PlannerTasks from './lib/PlannerTasks.svelte';
  import PlanFlow from './lib/PlanFlow.svelte';
  import ExamPrepFlow, { type ExamPrepRequest } from './lib/ExamPrepFlow.svelte';
  import FocusView from './lib/FocusView.svelte';
  import NotesView, { type NoteScope } from './lib/NotesView.svelte';
  import AvailabilitySettings from './lib/AvailabilitySettings.svelte';
  import AssistantSettings from './lib/AssistantSettings.svelte';
  import SemesterSettings from './lib/SemesterSettings.svelte';
  import CampusSettings from './lib/CampusSettings.svelte';
  import DeviceSyncSettings from './lib/DeviceSyncSettings.svelte';
  import StudiumView from './lib/StudiumView.svelte';
  import SetupFlow from './lib/SetupFlow.svelte';
  import ExtensionSettings from './lib/ExtensionSettings.svelte';
  import { contributed, enabledExtensions, navigation, settingsPanes, sourceExtensions, type SettingsPane } from './lib/extensions';
  import Hint from './lib/Hint.svelte';
  import { fade, fly, slide } from './lib/motion';
  import { isAndroid } from './lib/platform';
  import { backBase, backLayer, connectBack } from './lib/back';
  import { archiveError as message, archiveDay, groupScope, localDayKey, openTask, organizationLabel, scopeGroup, timeOptions } from './lib/archive-format';
  import { clock } from './lib/clock.svelte';
  import { focusClock, focusSeconds, focusStateLabel, plannerErrorCode, type PlanRequest } from './lib/planner';
  import { attentionLabel, isDeviceSyncStatus, privacyText, sidebarAlert, syncedChanges, syncOnResume } from './lib/device-sync';
  import type { ArchiveSummary, AutoTrashMonths, ClockFormat, EnergyProfile, Settings, Snapshot, SourceGroup, SourceInfo, SyncStatus, FeedStatus, Theme, ProactiveActivation, ProactiveSnapshot, RestoreOutcome, AutoUpdateCheck, UpdateInfo, CybercampusTask, TodoPrefill, PlannerTask, PlannerWorkSession, DeviceSyncStatus, PushOpened } from './lib/types';
  import { takePushOpened } from './lib/phone-push';

  const themes: { id: Theme; label: string; icon: string }[] = [
    { id: 'light', label: '라이트', icon: 'today' },
    { id: 'dark', label: '다크', icon: 'moon' },
    { id: 'system', label: '시스템', icon: 'monitor' },
  ];
  const energyProfiles: { id: EnergyProfile; label: string }[] = [
    { id: 'eco', label: '절전' },
    { id: 'balanced', label: '균형' },
    { id: 'performance', label: '성능' },
  ];
  const clockFormats: { id: ClockFormat; label: string }[] = [
    { id: '12h', label: '12시간' },
    { id: '24h', label: '24시간' },
  ];
  const autoTrashChoices: { months: AutoTrashMonths; label: string }[] = [
    { months: 0, label: '안 함' },
    { months: 1, label: '1개월' },
    { months: 3, label: '3개월' },
    { months: 6, label: '6개월' },
    { months: 12, label: '1년' },
    { months: 24, label: '2년' },
  ];
  let page = $state('today');
  let snapshot = $state<Snapshot | null>(null);
  let loading = $state(true);
  let busy = $state(false);
  let error = $state('');
  let notice = $state('');
  let desktop = $state(false);
  let proactiveActivation = $state<ProactiveActivation | null>(null);
  // An archived notice to open in the reader from elsewhere (a Cybercampus notification of it).
  let noticeRequest = $state<number | null>(null);
  let studiumActivation = $state(0);
  let pendingStudiumRoom: string | null = null;
  let pendingReminderDay: string | null = null;
  let pendingBlockReminder: string | null = null;
  // The block a clicked reminder named, for 오늘의 블록 to point at (a new token each click).
  let blockPoint = $state<{ id: string; token: number } | null>(null);
  let blockPoints = 0;
  let pendingReplanAlert: string | null = null;
  // The proposal a clicked 다시 맞추기 alert named, for 오늘의 블록 to open (a new token each click).
  let replanPoint = $state<{ id: string; token: number } | null>(null);
  let replanPoints = 0;
  let pendingOverloadAlert: string | null = null;
  let studiumEventGeneration = 0;
  const handledActivations = new Set<string>();
  // The first-run setup flow replaces the shell until it is finished or skipped.
  let showSetup = $state(false);
  // Kept while the app is open, so returning to Settings shows the last pane.
  let settingsPane = $state<SettingsPane>('extensions');
  // Only the core shell and what enabled extensions add are shown.
  let enabled = $derived(enabledExtensions(snapshot?.extensions));
  let panes = $derived(contributed(settingsPanes, enabled));
  let paneLabel = $derived(panes.find((item) => item.id === settingsPane)?.label ?? '');
  let restoreOutcome = $state<RestoreOutcome | null>(null);
  // Found by the automatic check; "나중에" hides it for this version until restart.
  let availableUpdate = $state<UpdateInfo | null>(null);
  let dismissedUpdate = $state('');
  let noticesEnabled = $derived(enabled.has('sogang_notices'));
  let theme = $state<Theme>('system');
  let systemDark = $state(false);
  // The phone shell (PHASE6-PLAN §2.1, DECISIONS D57): bottom tabs, 더 보기 and Settings as a list of
  // panes, each opened as its own page. main.ts marks the document for its CSS; desktop markup and CSS
  // never depend on it.
  const phone = isAndroid;
  let moreOpen = $state(false);
  let moreSheet = $state<HTMLDialogElement>();
  // A pane shown on its own (phone); the desktop always shows the list beside the pane.
  let paneOpen = $state(false);
  let heading = $derived(page === 'settings' ? (phone && paneOpen ? paneLabel : '설정') : page === 'focus' ? '집중' : navigation.find((item) => item.id === page)?.label ?? '');
  let dark = $derived(theme === 'dark' || (theme === 'system' && systemDark));
  // The header date follows the local day; the periodic timer below refreshes the key across midnight.
  let dayKey = $state(localDayKey(new Date()));
  let date = $derived(dayKey && new Intl.DateTimeFormat('ko-KR', { month: 'long', day: 'numeric', weekday: 'long' }).format(new Date()));
  // Archive context reported by ArchiveView; the sidebar reads it but never fetches it separately.
  let summary = $state<ArchiveSummary | null>(null);
  let sources = $state<SourceInfo[]>([]);
  let sourceGroups = $state<SourceGroup[]>([]);
  let syncStatus = $state<SyncStatus | null>(null);
  // A new token asks ArchiveView to reset its filters, optionally scoped to one board or group (`groupScope`).
  let sourceRequest = $state({ id: '', token: 0 });
  let activeSource = $state('');
  let weekPane = $state(false);
  // A new token asks the calendar page to select `day`, in its 학기 view when `view` is 'term'.
  let calendarRequest = $state<{ day: string; token: number; prefill: TodoPrefill | null; view?: 'month' | 'term' }>({ day: '', token: 0, prefill: null });
  let boards = $derived(sources.filter((item) => item.supported && item.subscribed));
  // 휴지통 belongs to the notice sources, but stays reachable while it still holds notices.
  let primaryNavigation = $derived(contributed(navigation, enabled).filter((item) => item.id !== 'trash'
    || sourceExtensions.some((owner) => enabled.has(owner.id)) || Boolean(summary?.trashed)));
  // The phone's four tabs: 오늘, 할 일, 캘린더 and 받은 소식 while shown, the next views in the sidebar's
  // order filling in for those turned off; 더 보기 holds the rest with the sidebar's other rows.
  const tabOrder = ['today', 'todos', 'calendar', 'inbox'];
  let tabs = $derived([
    ...tabOrder.flatMap((id) => primaryNavigation.filter((item) => item.id === id)),
    ...primaryNavigation.filter((item) => !tabOrder.includes(item.id)),
  ].slice(0, 4));
  let moreItems = $derived(primaryNavigation.filter((item) => !tabs.includes(item)));
  // Each enabled source extension gets a sidebar section: one feed per settings group holding a
  // subscribed board, then ungrouped boards by organization ("학사 공지" / "학사공지" repeat across them).
  // A group feed lists every board placed directly in it, so its count covers them all.
  let sidebarGroups = $derived(sourceExtensions.filter((owner) => enabled.has(owner.id)).map((owner) => {
    const owned = boards.filter((item) => item.extension === owner.id);
    const feeds = sourceGroups.filter((group) => owned.some((board) => board.group === group.id)).map((group) => {
      const members = sources.filter((item) => item.group === group.id);
      return { group, family: members[0].family, unread: members.reduce((sum, item) => sum + item.unread, 0) };
    });
    const organizations = new Map<string, SourceInfo[]>();
    for (const board of owned.filter((item) => !sourceGroups.some((group) => group.id === item.group))) {
      const label = organizationLabel(board.organization);
      organizations.set(label, [...(organizations.get(label) ?? []), board]);
    }
    return { ...owner, name: snapshot?.extensions.find((extension) => extension.id === owner.id)?.display_name ?? owner.id, feeds, organizations: [...organizations] };
  }));
  // A page or pane whose extension was just turned off falls back to the core shell.
  // A board scope keeps the inbox open: its owner may be Cybercampus alone.
  $effect(() => {
    if (!snapshot) return;
    if (page !== 'settings' && !(page === 'focus' && planning) && !primaryNavigation.some((item) => item.id === page) && !(page === 'inbox' && boards.some((board) => board.id === activeSource || groupScope(board.group ?? '') === activeSource))) page = 'today';
    if (!panes.some((item) => item.id === settingsPane)) settingsPane = 'extensions';
  });
  let scopedBoard = $derived(page === 'inbox' && activeSource ? sources.find((item) => item.id === activeSource) ?? null : null);
  let scopedGroup = $derived(page === 'inbox' ? sourceGroups.find((group) => group.id === scopeGroup(activeSource)) ?? null : null);
  // A board chosen inside a group feed keeps the group's sidebar entry current.
  let currentFeed = $derived(page === 'inbox' ? scopeGroup(activeSource) ?? scopedBoard?.group ?? null : null);
  // A page without a tab (a board, 노트, 설정, 집중 …) is reached through 더 보기, which is then current.
  let moreCurrent = $derived(!tabs.some((item) => page === item.id && !activeSource));
  // Only the open-task count is shown; the 과제·마감 page loads its own list.
  let tasks = $state<CybercampusTask[]>([]);
  let now = $state(Date.now());
  let openTasks = $derived(tasks.filter((task) => openTask(task, now)).length);
  // Each context refresh (sync finished, reader closed) and each page change reloads them, like the archive counts.
  $effect(() => {
    void sources; void page;
    if (!desktop || !enabled.has('cybercampus')) { tasks = []; return; }
    let current = true;
    void invoke<CybercampusTask[]>('cybercampus_tasks').then((value) => { if (current) tasks = value; }).catch(() => { /* The 과제·마감 page reports load failures. */ });
    return () => { current = false; };
  });
  // Bumped by every planner write; what shows planner data reads it again.
  let plannerRevision = $state(0);
  // The open 계획 세우기 (PlanFlow), and a count of its approvals and schedules (and of device sync
  // rounds that wrote here) the 할 일 page reloads on.
  let planRequest = $state<PlanRequest | null>(null);
  let planned = $state(0);
  // 기기 동기화 (PHASE5-PLAN §2.7, task C26): this device's status, read as the app opens and then
  // following device-sync://status, for the sidebar's one line while it needs the person; reading it
  // asks no server (I1). `synced` counts the rounds and choices that wrote another device's records
  // here (device-sync://changed): the open screens read again.
  let deviceSync = $state<DeviceSyncStatus | null>(null);
  let deviceSyncHeard = false;
  let synced = $state(0);
  // What the last rounds' merges told the person to look at (C26's gap, task Z4): the plans whose
  // blocks ahead gave way to another device's (다시 맞추기 필요, kept until that plan is replanned or
  // the line is closed) and whether terms overlap since (until 설정 › 학기 opens, which says which).
  // They live as long as this window: a restart forgets them, and the term warning stays in 설정 › 학기.
  let syncReplan = $state<string[]>([]);
  let syncTerms = $state(false);
  let snapshotReads = 0;
  // ArchiveView reports the sidebar's counts while it shows; the other pages leave them to App.
  let archivePage = $derived(!['settings', 'focus', 'todos', 'notes', 'tasks', 'studium'].includes(page));
  // Where 계획 세우기 buttons show: the planner is on in the desktop app.
  let planning = $derived(desktop && enabled.has('planner'));
  function openPlan(request: PlanRequest) {
    planRequest = request;
  }
  // The open 시험 준비 (ExamPrepFlow), opened from 설정 › 학기's exam list and the calendar's 학기 view.
  let examRequest = $state<ExamPrepRequest | null>(null);
  // 노트 narrowed to one task, asked from its 할 일 row; the page takes it once.
  let notesRequest = $state<NoteScope | null>(null);
  function openNotes(scope: NoteScope) {
    notesRequest = scope;
    void navigate('notes');
  }
  // 집중 (PHASE2-PLAN §2.4, §2.10): the session the sidebar's focus row shows,
  // the active one or else the paused one changed last, read again after every
  // planner write; and the one the focus page opens on (a new token switches it).
  let focus = $state<PlannerWorkSession | null>(null);
  let focusRequest = $state<{ session: PlannerWorkSession | null; token: number }>({ session: null, token: 0 });
  let focusRow = $derived(planning && (focus?.state === 'active' || focus?.state === 'paused') ? focus : null);
  // A session of this device still active at the first read was not paused when Rhythm last
  // quit (a crash, an update), so the time it was off counted as focus: the
  // focus page asks to end or keep it (PHASE2-PLAN R8). Another device's session
  // (device sync) runs on that device's clock and is shown as it is (DECISIONS D65).
  let focusLeftOpen = $state<string | null>(null);
  let focusChecked = false;
  // Counts focus writes, so a read that started before one does not undo it.
  let focusWrites = 0;
  // Ticks each second while a session runs or the focus page shows.
  let focusNow = $state(Date.now());
  async function readFocus(): Promise<PlannerWorkSession | null> {
    const writes = focusWrites;
    const session = await invoke<PlannerWorkSession | null>('planner_active_session');
    if (writes === focusWrites) {
      focus = session;
      // Android ends a backgrounded app without telling it, which is not quitting: on the phone the
      // session counts on and nothing is asked (PHASE6-PLAN §2.11).
      if (!phone && !focusChecked && session?.state === 'active' && session.this_device) focusLeftOpen = session.id;
      focusChecked = true;
    }
    return session;
  }
  $effect(() => {
    void plannerRevision;
    if (!planning) { focus = null; return; }
    untrack(() => void readFocus().catch(() => { /* The row waits for the next read; the focus page reports its own failures. */ }));
  });
  $effect(() => {
    if (focusRow?.state !== 'active' && page !== 'focus') return;
    focusNow = Date.now();
    const timer = window.setInterval(() => { focusNow = Date.now(); }, 1000);
    return () => window.clearInterval(timer);
  });
  function openFocus(session: PlannerWorkSession | null = focus) {
    focusRequest = { session, token: focusRequest.token + 1 };
    void navigate('focus');
  }
  // A focus write's answer (a start, pause, resume or completion): the row follows the session it changed,
  // unless planner://session-changed already brought a later version of it.
  function focusChanged(session: PlannerWorkSession) {
    if (focus?.id === session.id && focus.version > session.version) return;
    focusWrites++;
    focusChecked = true;
    if (session.id === focusLeftOpen && session.state !== 'active') focusLeftOpen = null;
    if (session.state === 'active' || session.state === 'paused') {
      focus = session;
      return;
    }
    // A finished session leaves the row to a paused one, if any, and marked its block done.
    if (focus?.id === session.id) focus = null;
    plannerRevision++;
  }
  // planner://session-changed (PHASE4-PLAN §2.3): a session command committed in
  // some window, this one's included (the Studium mini window pauses and
  // resumes). The row takes a later version of its own session at once; any
  // other change (a completion, another session) reads the row's session again.
  function sessionAnnounced(session: unknown) {
    if (!planning || !isSessionPayload(session)) return;
    focusChecked = true;
    if (session.id === focusLeftOpen && session.state !== 'active') focusLeftOpen = null;
    if ((session.state === 'active' || session.state === 'paused') && (!focus || focus.id === session.id)) {
      if (!focus || session.version > focus.version) {
        focusWrites++;
        focus = session;
      }
      return;
    }
    void readFocus().catch(() => { /* The row waits for the next read. */ });
  }
  function isSessionPayload(value: unknown): value is PlannerWorkSession {
    if (typeof value !== 'object' || value === null) return false;
    const { id, state, version } = value as Partial<PlannerWorkSession>;
    return typeof id === 'string' && typeof state === 'string' && Number.isInteger(version);
  }
  // studium://open-focus: the mini window's 집중 화면 열기 brought this window forward; it opens 집중 on the row's session.
  async function openFocusFromMini() {
    if (!snapshot || showSetup || !planning) return;
    try { await readFocus(); } catch { /* The page opens on the session last read. */ }
    openFocus();
  }
  // Open tasks due today or earlier (overdue included), for the 할 일 count.
  let dueTasks = $state(0);
  $effect(() => {
    void sources; void page; void plannerRevision;
    const day = dayKey;
    if (!desktop || !enabled.has('planner')) { dueTasks = 0; return; }
    let current = true;
    void invoke<PlannerTask[]>('planner_list_open_tasks', { dueThrough: day }).then((value) => { if (current) dueTasks = value.length; }).catch(() => { /* The 할 일 page reports load failures. */ });
    return () => { current = false; };
  });
  function navCount(id: string): { count: number; label: string } | null {
    const entry = id === 'today' ? summary && { count: summary.new_since_sync, label: '최근 동기화로 새 공지' }
      : id === 'todos' ? { count: dueTasks, label: '오늘까지 할 일' }
      : id === 'inbox' ? summary && { count: summary.unread, label: '읽지 않은 공지' }
      : id === 'search' ? summary && { count: summary.documents, label: '보관된 공지' }
      : id === 'bookmark' ? summary && { count: summary.saved, label: '저장한 공지' }
      : id === 'tasks' ? { count: openTasks, label: '남은 과제' }
      : id === 'trash' ? summary && { count: summary.trashed, label: '휴지통의 공지' } : null;
    return entry?.count ? entry : null;
  }
  // Public boards arrive through the feed, so its last successful check stands for them (#274);
  // Cybercampus keeps its own last run. Reloaded on each context refresh, which follows every finished feed sync.
  let feedChecked = $state<string | null>(null);
  $effect(() => {
    void sources;
    if (!desktop || !enabled.has('sogang_notices')) { feedChecked = null; return; }
    let current = true;
    void invoke<FeedStatus>('feed_status').then((value) => { if (current) feedChecked = value.checked_at; }).catch(() => { /* The feed pane reports failures. */ });
    return () => { current = false; };
  });
  // A device whose Rhythm 계정 keeps the eClass login on its server never fetches 사이버캠퍼스 itself: its
  // 마지막 확인 is the server's last fetch, as device sync's rounds hear it (F2a).
  let serverCampus = $derived(deviceSync?.account?.server_campus ?? null);
  let lastChecked = $derived([
    ...boards.filter((item) => item.id === 'cybercampus').map((item) => serverCampus ? serverCampus.last_success_at : item.last_success),
    boards.some((item) => item.id !== 'cybercampus') ? feedChecked : null,
  ].reduce<string | null>((latest, value) => !value || (latest && latest >= value) ? latest : value, null));

  $effect(() => {
    document.documentElement.dataset.theme = dark ? 'dark' : 'light';
    document.documentElement.style.colorScheme = dark ? 'dark' : 'light';
  });

  onMount(() => {
    desktop = isTauri();
    const media = window.matchMedia('(prefers-color-scheme: dark)');
    let mounted = true;
    let unlistenNotification: (() => void) | undefined;
    let unlistenStudiumNotification: (() => void) | undefined;
    let unlistenReminder: (() => void) | undefined;
    let unlistenBlockReminder: (() => void) | undefined;
    let unlistenReplanAlert: (() => void) | undefined;
    let unlistenOverloadAlert: (() => void) | undefined;
    let unlistenSession: (() => void) | undefined;
    let unlistenOpenFocus: (() => void) | undefined;
    let unlistenUpdate: (() => void) | undefined;
    let unlistenDeviceSync: (() => void) | undefined;
    let unlistenDeviceSyncChanged: (() => void) | undefined;
    let unlistenPushOpened: (() => void) | undefined;
    systemDark = media.matches;
    const update = () => { systemDark = media.matches; };
    media.addEventListener('change', update);
    // The Android back button goes through lib/back.ts while there is something to close.
    const disconnectBack = phone && desktop ? connectBack(onBackButtonPress) : null;
    // Coming forward on the phone runs a sync round when the last is over two minutes old (PHASE6-PLAN §2.11).
    const stopResume = phone && desktop ? syncOnResume(invoke) : null;
    if (desktop) {
      // Subscribe before asking, so a check finishing in between is not lost.
      // The announcement is optional; failures leave the rest of the app alone.
      void listen<UpdateInfo>('updater://available', (event) => { availableUpdate = event.payload; }).then((unlisten) => {
        if (mounted) unlistenUpdate = unlisten;
        else unlisten();
        return invoke<AutoUpdateCheck>('updater_auto_check');
      }).then((value) => {
        if (mounted && value?.available) availableUpdate ??= value.available;
      }).catch(() => {});
      void listen<ProactiveActivation>('proactive://notification-clicked', (event) => {
        handleProactiveActivation(event.payload);
      }).then((unlisten) => {
        if (mounted) {
          unlistenNotification = unlisten;
          void load();
        } else unlisten();
      }).catch((reason) => {
        if (mounted) {
          void load().then(() => {
            if (mounted) error = `알림 클릭 기능을 시작하지 못했습니다: ${message(reason)}`;
          });
        }
      });
      void listen<string>('studium://notification-clicked', (event) => {
        if (!isStudiumRoom(event.payload)) return;
        studiumEventGeneration++;
        handleStudiumActivation(event.payload);
      }).then((unlisten) => {
        if (!mounted) { unlisten(); return null; }
        unlistenStudiumNotification = unlisten;
        const generation = studiumEventGeneration;
        return invoke<string | null>('studium_notification_activation').then((roomId) => {
          if (mounted && generation === studiumEventGeneration && roomId) handleStudiumActivation(roomId);
        });
      }).catch(() => { /* Optional click recovery must not block the shell. */ });
      void listen<string>('calendar://reminder-clicked', (event) => handleReminderActivation(event.payload)).then((unlisten) => {
        if (!mounted) { unlisten(); return null; }
        unlistenReminder = unlisten;
        return invoke<string | null>('calendar_reminder_activation').then((day) => {
          if (mounted && day) handleReminderActivation(day);
        });
      }).catch(() => { /* Optional click recovery must not block the shell. */ });
      void listen<string>('planner://block-reminder-clicked', (event) => handleBlockReminderActivation(event.payload)).then((unlisten) => {
        if (!mounted) { unlisten(); return null; }
        unlistenBlockReminder = unlisten;
        return invoke<string | null>('planner_block_reminder_activation').then((block) => {
          if (mounted && block) handleBlockReminderActivation(block);
        });
      }).catch(() => { /* Optional click recovery must not block the shell. */ });
      void listen<string>('planner://replan-alert-clicked', (event) => handleReplanAlertActivation(event.payload)).then((unlisten) => {
        if (!mounted) { unlisten(); return null; }
        unlistenReplanAlert = unlisten;
        return invoke<string | null>('planner_replan_alert_activation').then((proposal) => {
          if (mounted && proposal) handleReplanAlertActivation(proposal);
        });
      }).catch(() => { /* Optional click recovery must not block the shell. */ });
      void listen<string>('planner://overload-alert-clicked', (event) => handleOverloadAlertActivation(event.payload)).then((unlisten) => {
        if (!mounted) { unlisten(); return null; }
        unlistenOverloadAlert = unlisten;
        return invoke<string | null>('planner_overload_alert_activation').then((week) => {
          if (mounted && week) handleOverloadAlertActivation(week);
        });
      }).catch(() => { /* Optional click recovery must not block the shell. */ });
      // A tapped server push on the phone (PHASE8-PLAN §2.6; N5, B38, C36).
      if (phone) void listen<string>('device-sync://push-opened', () => void takePush()).then((unlisten) => {
        if (mounted) unlistenPushOpened = unlisten;
        else unlisten();
      }).catch(() => { /* Optional click routing must not block the shell. */ });
      void listen<unknown>('planner://session-changed', (event) => sessionAnnounced(event.payload)).then((unlisten) => {
        if (mounted) unlistenSession = unlisten;
        else unlisten();
      }).catch(() => { /* The focus row still follows this window's writes and reads. */ });
      void listen<null>('studium://open-focus', () => void openFocusFromMini()).then((unlisten) => {
        if (mounted) unlistenOpenFocus = unlisten;
        else unlisten();
      }).catch(() => { /* The mini window still brings this window forward. */ });
      // Subscribe before asking, so a status announced in between is not lost; a later announcement wins.
      void listen<unknown>('device-sync://status', (event) => {
        if (!isDeviceSyncStatus(event.payload)) return;
        deviceSyncHeard = true;
        deviceSync = event.payload;
      }).then((unlisten) => {
        if (!mounted) { unlisten(); return null; }
        unlistenDeviceSync = unlisten;
        return invoke<DeviceSyncStatus>('device_sync_status').then((value) => {
          if (mounted && !deviceSyncHeard && isDeviceSyncStatus(value)) deviceSync = value;
        });
      }).catch(() => { /* Without it the sidebar shows no device sync line; the settings pane reads its own. */ });
      void listen<unknown>('device-sync://changed', (event) => deviceSyncChanged(event.payload)).then((unlisten) => {
        if (mounted) unlistenDeviceSyncChanged = unlisten;
        else unlisten();
      }).catch(() => { /* Screens still read again on their own triggers. */ });
    } else loading = false;
    const healthTimer = window.setInterval(() => {
      dayKey = localDayKey(new Date());
      now = Date.now();
    }, 5000);
    return () => {
      mounted = false;
      unlistenNotification?.();
      unlistenStudiumNotification?.();
      unlistenReminder?.();
      unlistenBlockReminder?.();
      unlistenReplanAlert?.();
      unlistenOverloadAlert?.();
      unlistenSession?.();
      unlistenOpenFocus?.();
      unlistenUpdate?.();
      unlistenDeviceSync?.();
      unlistenDeviceSyncChanged?.();
      unlistenPushOpened?.();
      media.removeEventListener('change', update);
      window.clearInterval(healthTimer);
      disconnectBack?.();
      stopResume?.();
    };
  });

  // device-sync://changed: a round or a choice wrote another device's records here. The settings
  // (theme, clock, extensions) and every open screen read again: planner data through its revision,
  // 할 일 through `planned`, the archive pages, notes and 과제·마감 through `synced`, 열람실 as after
  // a notification click (no new seat check), and the sidebar's counts. A settings pane reads its
  // data when it opens. The merge's 다시 맞추기 필요 and overlapping terms go to 오늘.
  function deviceSyncChanged(payload: unknown) {
    const { replan, overlappingTerms } = syncedChanges(payload);
    if (replan.length) syncReplan = [...new Set([...syncReplan, ...replan])];
    if (overlappingTerms) syncTerms = true;
    if (!snapshot) return;
    synced++;
    plannerRevision++;
    planned++;
    studiumActivation++;
    void refreshSnapshot();
    if (!archivePage) void refreshCounts();
  }

  async function refreshSnapshot() {
    const read = ++snapshotReads;
    try {
      const next = await invoke<Snapshot>('get_snapshot');
      // A settings save in flight answers with its own snapshot.
      if (read !== snapshotReads || busy) return;
      snapshot = next;
      theme = next.settings.theme;
    } catch { /* The next read or save brings it. */ }
  }

  async function refreshCounts() {
    try {
      const [counts, catalog, tree] = await Promise.all([
        invoke<ArchiveSummary>('archive_summary'), invoke<SourceInfo[]>('archive_sources'), invoke<SourceGroup[]>('archive_source_groups'),
      ]);
      summary = counts;
      sources = catalog;
      sourceGroups = tree;
    } catch { /* The archive pages read them when they open. */ }
  }

  async function navigate(destination: string, sourceId = '') {
    moreOpen = false;
    paneOpen = false;
    page = destination;
    sourceRequest = { id: sourceId, token: sourceRequest.token + 1 };
    activeSource = sourceId;
    notice = '';
    await showTop();
  }

  // Opens the calendar on one day, optionally with a prefilled new-todo form, or on the week of that day in its 학기 view.
  async function openCalendar(day: string, prefill: TodoPrefill | null = null, view: 'month' | 'term' = 'month') {
    await navigate('calendar');
    calendarRequest = { day, token: calendarRequest.token + 1, prefill, view };
  }

  async function showTop() {
    history.replaceState(null, '', location.pathname + location.search);
    await tick();
    window.scrollTo({ top: 0, behavior: 'instant' });
    document.getElementById('main')?.focus({ preventScroll: true });
  }

  function handleProactiveActivation(payload: ProactiveActivation) {
    if (!Number.isSafeInteger(payload.document_id) || payload.document_id <= 0
      || !Number.isSafeInteger(payload.revision_id) || payload.revision_id <= 0
      || !Number.isSafeInteger(payload.event_id) || payload.event_id <= 0
      || !Number.isSafeInteger(payload.attempt_count) || payload.attempt_count < 0) return;
    // The same activation can arrive through the event and the one-shot snapshot,
    // even long after the first delivery. A later attempt is a distinct click.
    const activationKey = `${payload.event_id}:${payload.attempt_count}`;
    if (handledActivations.has(activationKey)) return;
    handledActivations.add(activationKey);
    const eventIds = Array.isArray(payload.event_ids)
      ? payload.event_ids.filter((id) => Number.isSafeInteger(id) && id > 0) : [payload.event_id];
    void openProactiveDocument(payload.document_id, payload.revision_id, payload.event_id, payload.attempt_count, eventIds);
  }

  function isStudiumRoom(roomId: unknown): roomId is string {
    return typeof roomId === 'string' && ['19', '5', '6', '11', '15', '16', '18'].includes(roomId);
  }

  // A clicked todo reminder opens the calendar on the todo's day.
  function handleReminderActivation(day: string) {
    if (!/^\d{4}-\d{2}-\d{2}$/.test(day)) return;
    if (!snapshot || showSetup) { pendingReminderDay = day; return; }
    pendingReminderDay = null;
    if (enabled.has('calendar')) void openCalendar(day);
  }

  // A clicked block reminder opens 오늘, where the day's blocks are; the payload is the block's id.
  function handleBlockReminderActivation(block: unknown) {
    if (typeof block !== 'string' || !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(block)) return;
    if (!snapshot || showSetup) { pendingBlockReminder = block; return; }
    pendingBlockReminder = null;
    if (!enabled.has('planner')) return;
    blockPoint = { id: block, token: ++blockPoints };
    void navigate('today');
  }

  // A clicked 다시 맞추기 alert opens 오늘 on its proposal; the payload is the proposal's id.
  function handleReplanAlertActivation(proposal: unknown) {
    if (typeof proposal !== 'string' || !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(proposal)) return;
    if (!snapshot || showSetup) { pendingReplanAlert = proposal; return; }
    pendingReplanAlert = null;
    if (!enabled.has('planner')) return;
    replanPoint = { id: proposal, token: ++replanPoints };
    void navigate('today');
  }

  // A clicked 과부하 주 alert opens the calendar's 학기 view on its week (the month on that week while 학기 cannot show);
  // the payload is the week's Monday. Without the calendar the click only brought the window forward.
  function handleOverloadAlertActivation(week: unknown) {
    if (typeof week !== 'string' || !/^\d{4}-\d{2}-\d{2}$/.test(week) || Number.isNaN(Date.parse(week))) return;
    if (!snapshot || showSetup) { pendingOverloadAlert = week; return; }
    pendingOverloadAlert = null;
    if (!enabled.has('calendar')) return;
    void openCalendar(week, null, 'term');
  }

  // A tapped server push names what it was about (B38's targets): a 다시 맞추기 proposal and a 과부하 주 open as this
  // device's own alerts do, a 과제·마감 its page, and a notice opens itself when this phone has it (the backend finds it
  // by its source's key, F2a), else 받은 소식. The target is taken once from the backend, at the event and at start, so
  // a push tapped while Rhythm was closed opens the same place once the shell is ready; during setup, or without the
  // page's extension, the tap only brought the app forward.
  let pendingPush: PushOpened | null = null;
  // Only a phone logged in to a Rhythm 계정 gets pushes: one tapped before the page listened (it started the app)
  // is taken once such a status is heard, and no other device asks (PHASE8-PLAN §2.10).
  let pushTakenAtStart = false;
  $effect(() => {
    if (!phone || pushTakenAtStart || !deviceSync?.account) return;
    pushTakenAtStart = true;
    void takePush();
  });
  async function takePush() {
    let opened: PushOpened | null = null;
    try { opened = await takePushOpened(); } catch { return; }
    if (opened) handlePushOpened(opened);
  }
  function handlePushOpened(opened: PushOpened) {
    const target = opened.target;
    if (typeof target !== 'string' || target.length > 512) return;
    const [kind, ...rest] = target.split('/');
    if (kind === 'replan') void pointPushedReplan(rest.join('/'));
    else if (kind === 'overload') handleOverloadAlertActivation(rest.join('/'));
    else if (!snapshot) pendingPush = opened;
    else if (showSetup) return;
    else if (kind === 'task' && enabled.has('cybercampus')) void navigate('tasks');
    else if (kind === 'notice' && primaryNavigation.some((item) => item.id === 'inbox')) {
      if (opened.document_id !== null) void openArchivedNotice(opened.document_id);
      else void navigate('inbox');
    }
  }

  // A 다시 맞추기 push can come before the round that brings its proposal: while Rhythm is behind Android cuts its
  // network, and an app the tap started has had no round yet (Z12 saw "찾을 수 없습니다" above the proposal itself).
  // When the proposal is not here, one round first; then 오늘 opens it, or says it is gone.
  async function pointPushedReplan(proposal: string) {
    if (/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(proposal)) {
      try {
        await invoke('planner_get_replan_proposal', { id: proposal });
      } catch (reason) {
        if (plannerErrorCode(reason) === 'not_found') {
          try { await invoke('device_sync_now'); } catch { /* 오늘 says the proposal is not found. */ }
        }
      }
    }
    handleReplanAlertActivation(proposal);
  }

  function handleStudiumActivation(roomId: string) {
    if (!isStudiumRoom(roomId)) return;
    if (!snapshot || showSetup) { pendingStudiumRoom = roomId; return; }
    pendingStudiumRoom = null;
    if (!enabled.has('studium')) return;
    // Native activation already validated the token and persisted the view room.
    // Refresh an open page to read it, with no new seat check or notification.
    studiumActivation++;
    void navigate('studium');
  }

  $effect(() => { if (snapshot) clock.format = snapshot.settings.clock_format; });

  async function load() {
    loading = true;
    error = '';
    try {
      snapshot = await invoke<Snapshot>('get_snapshot');
      theme = snapshot.settings.theme;
      showSetup = !snapshot.onboarding_completed;
      try {
        const proactive = await invoke<ProactiveSnapshot>('proactive_snapshot');
        if (proactive.pending_activation) handleProactiveActivation(proactive.pending_activation);
      } catch { /* The archive remains usable if proactive state is unavailable. */ }
      try { restoreOutcome = await invoke<RestoreOutcome | null>('backup_restore_outcome'); }
      catch { /* A missing report must not block the restored archive. */ }
      if (pendingStudiumRoom) handleStudiumActivation(pendingStudiumRoom);
      if (pendingReminderDay) handleReminderActivation(pendingReminderDay);
      if (pendingBlockReminder) handleBlockReminderActivation(pendingBlockReminder);
      if (pendingReplanAlert) handleReplanAlertActivation(pendingReplanAlert);
      if (pendingOverloadAlert) handleOverloadAlertActivation(pendingOverloadAlert);
      if (pendingPush) { const opened = pendingPush; pendingPush = null; handlePushOpened(opened); }
    } catch (reason) {
      error = message(reason);
    } finally {
      loading = false;
    }
  }

  async function save(patch: Partial<Settings>) {
    if (!snapshot || busy) return;
    busy = true;
    error = '';
    notice = '';
    if (patch.theme) theme = patch.theme;
    try {
      snapshot = await invoke<Snapshot>('save_settings', { settings: { ...snapshot.settings, ...patch } });
      theme = snapshot.settings.theme;
      notice = '설정을 저장했습니다.';
    } catch (reason) {
      theme = snapshot.settings.theme;
      error = message(reason);
    } finally {
      busy = false;
    }
  }

  function openSetup() {
    error = '';
    notice = '';
    showSetup = true;
  }

  // Finishing and skipping both end the flow; a rerun ends the same way.
  async function finishSetup() {
    error = '';
    try {
      snapshot = await invoke<Snapshot>('complete_onboarding');
      showSetup = false;
      await navigate('today');
      if (pendingStudiumRoom) handleStudiumActivation(pendingStudiumRoom);
      if (pendingReminderDay) handleReminderActivation(pendingReminderDay);
      if (pendingBlockReminder) handleBlockReminderActivation(pendingBlockReminder);
      if (pendingReplanAlert) handleReplanAlertActivation(pendingReplanAlert);
      if (pendingOverloadAlert) handleOverloadAlertActivation(pendingOverloadAlert);
    } catch (reason) { error = message(reason); }
  }

  async function toggleExtension(id: string, enabled: boolean) {
    if (busy) return;
    busy = true;
    error = '';
    notice = '';
    try {
      snapshot = await invoke<Snapshot>('set_extension', { id, enabled });
      notice = '확장 기능 사용 설정을 저장했습니다.';
    } catch (reason) {
      error = message(reason);
    } finally { busy = false; }
  }

  // Opens a settings pane from elsewhere and moves focus to its heading (or a target inside it).
  // 설정 › 학기 names the overlapping terms itself: 오늘's line has done its part once it shows.
  $effect(() => {
    if (page === 'settings' && settingsPane === 'semester') syncTerms = false;
  });

  async function openSettings(pane: SettingsPane, target = 'settings-pane-title') {
    await navigate('settings');
    settingsPane = pane;
    paneOpen = true;
    await tick();
    const element = document.getElementById(target);
    element?.scrollIntoView({ block: 'start', behavior: 'instant' });
    element?.focus({ preventScroll: true });
  }

  function updateSettings() {
    return openSettings('data', 'about-title');
  }

  // A pane chosen from the list; on the phone it replaces the list until back or the title bar's ‹.
  async function openPane(pane: SettingsPane) {
    settingsPane = pane;
    if (!phone) return;
    paneOpen = true;
    await tick();
    document.getElementById('settings-pane-title')?.focus({ preventScroll: true });
    window.scrollTo({ top: 0, behavior: 'instant' });
  }

  async function closePane() {
    paneOpen = false;
    await tick();
    window.scrollTo({ top: 0, behavior: 'instant' });
    document.getElementById(`pane-item-${settingsPane}`)?.focus();
  }

  // 더 보기 is a modal sheet: Escape, the back button, 닫기 and a tap beside it close it, and focus
  // returns to its tab; choosing a row navigates, which closes it.
  function closeMore() {
    if (moreSheet?.open) moreSheet.close();
    moreOpen = false;
  }

  function showSheet(node: HTMLDialogElement) {
    node.showModal();
  }

  // The back button's layers on the phone (lib/back.ts): a pane shown on its own goes back to the list,
  // and any page but 오늘 goes back to 오늘. The sheet, dialogs and popovers are found by back.ts itself.
  $effect(() => {
    if (phone && page === 'settings' && paneOpen) return backLayer(() => void closePane());
  });
  $effect(() => {
    if (!phone) return;
    backBase(!showSetup && page !== 'today' ? () => void navigate('today') : null);
    return () => backBase(null);
  });

  async function openProactiveDocument(documentId: number, revisionId: number, eventId: number, attemptCount = 1, eventIds: number[] = [eventId]) {
    if (eventIds.length > 1) {
      proactiveActivation = null;
      await openSettings('notifications', 'notification-history-title');
      return;
    }
    proactiveActivation = { document_id: documentId, revision_id: revisionId, event_id: eventId, attempt_count: attemptCount, event_ids: eventIds };
    page = 'inbox';
    notice = '';
    await showTop();
  }

  async function openArchivedNotice(documentId: number) {
    noticeRequest = documentId;
    page = 'inbox';
    notice = '';
    await showTop();
  }

  function checkedLabel(value: string): string {
    const day = archiveDay(value);
    if (!day) return value;
    if (day !== localDayKey(new Date())) return `${Number(day.slice(5, 7))}월 ${Number(day.slice(8, 10))}일`;
    const time = new Date(/^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}$/.test(value) ? `${value.replace(' ', 'T')}Z` : value);
    return Number.isNaN(time.getTime()) ? '오늘' : `오늘 ${new Intl.DateTimeFormat('ko-KR', timeOptions(clock.format)).format(time)}`;
  }

  function storageSize(bytes: number) {
    return bytes < 1024 * 1024 ? `${(bytes / 1024).toFixed(1)} KB` : `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  }
</script>

<svelte:head><title>Rhythm</title><meta name="description" content="나의 하루를 정돈하는 로컬 퍼스트 개인 커맨드 센터" /></svelte:head>

<!-- The navigation rows the desktop sidebar and the phone's 더 보기 sheet both show (PHASE6-PLAN §2.1). -->
{#snippet navList(items: typeof primaryNavigation)}
  <ul class="source-list">
    {#each items as item}
      {@const count = navCount(item.id)}
      <li><button class="source-item" class:active={page === item.id && !activeSource} aria-label={item.label} aria-current={page === item.id && !activeSource ? 'page' : undefined} aria-describedby={count ? `nav-count-${item.id}` : undefined} onclick={() => navigate(item.id)}>
        <Icon name={item.id === 'studium' ? 'boards' : item.id} size={17} /><span class="source-label">{item.label}</span>
        {#if count}<span class="count" aria-hidden="true">{count.count.toLocaleString('ko-KR')}</span><span class="sr-only" id={`nav-count-${item.id}`}>{count.label} {count.count}개</span>{/if}
      </button></li>
    {/each}
  </ul>
{/snippet}
{#snippet sourceGroupsNav()}
  {#each sidebarGroups as group (group.id)}
    <p class="source-group-heading" id={`group-${group.id}`}>{group.name}</p>
    <ul class="source-list" aria-labelledby={`group-${group.id}`}>
      {#each group.feeds as feed (feed.group.id)}
        <li><button class="source-item board" class:active={currentFeed === feed.group.id} aria-current={currentFeed === feed.group.id ? 'page' : undefined} aria-label={feed.group.name} aria-describedby={feed.unread ? `feed-count-${feed.group.id}` : undefined} onclick={() => navigate('inbox', groupScope(feed.group.id))}>
          <span class={`board-swatch family-${feed.family}`} aria-hidden="true"></span><span class="source-label">{feed.group.name}</span>
          {#if feed.unread}<span class="count" aria-hidden="true">{feed.unread.toLocaleString('ko-KR')}</span><span class="sr-only" id={`feed-count-${feed.group.id}`}>읽지 않은 공지 {feed.unread}개</span>{/if}
        </button></li>
      {/each}
      {#each group.organizations as [organization, members] (organization)}
        <!-- An organization named like its section (사이버캠퍼스) would only repeat the heading. -->
        {#if organization !== group.name}<li class="board-organization" aria-hidden="true">{organization}</li>{/if}
        {#each members as board (board.id)}
          <li><button class="source-item board" class:active={page === 'inbox' && activeSource === board.id} aria-current={page === 'inbox' && activeSource === board.id ? 'page' : undefined} aria-label={`${organizationLabel(board.organization)} ${board.name}`} aria-describedby={board.unread ? `board-count-${board.id}` : undefined} onclick={() => navigate('inbox', board.id)}>
            <span class={`board-swatch family-${board.family}`} aria-hidden="true"></span><span class="source-label">{board.name}</span>
            {#if board.unread}<span class="count" aria-hidden="true">{board.unread.toLocaleString('ko-KR')}</span><span class="sr-only" id={`board-count-${board.id}`}>읽지 않은 공지 {board.unread}개</span>{/if}
          </button></li>
        {/each}
      {:else}
        {#if !group.feeds.length}<li><button class="source-item quiet" onclick={() => openSettings(group.pane)}><span class="source-label">구독한 게시판 없음 · 설정</span></button></li>{/if}
      {/each}
    </ul>
  {/each}
{/snippet}
{#snippet focusButton(kind: string)}
  {#if focusRow}
    {@const leftOpen = focusRow.id === focusLeftOpen && focusRow.state === 'active'}
    {@const label = `${leftOpen ? '확인 필요' : focusStateLabel(focusRow)}${focusRow.this_device ? '' : ' · 다른 기기'} · ${focusRow.task_title ?? '삭제된 할 일'}`}
    <button class={kind} class:active={page === 'focus'} aria-label={label} aria-current={page === 'focus' ? 'page' : undefined} onclick={() => openFocus()}>
      <Icon name={leftOpen ? 'warning' : 'clock'} size={17} /><span class="source-label">{label}</span><span class="count" aria-hidden="true">{focusClock(focusSeconds(focusRow, focusNow))}</span>
    </button>
  {/if}
{/snippet}
{#snippet deviceSyncRow()}
  {#if deviceSync && sidebarAlert(deviceSync)}
    {@const label = `기기 동기화 · ${attentionLabel(deviceSync)}`}
    <button class="source-item device-sync-row" class:active={page === 'settings' && settingsPane === 'device-sync'} aria-label={label} aria-current={page === 'settings' && settingsPane === 'device-sync' ? 'page' : undefined} onclick={() => void openSettings('device-sync')}>
      <Icon name="warning" size={17} /><span class="source-label">{label}</span>
    </button>
  {/if}
{/snippet}
{#snippet syncLine()}
  <p class="sync-line" role="status">
    {#if syncStatus?.running}<Icon name="refresh" size={14} /><span>{syncStatus.message}{#if syncStatus.active.length === 1 && syncStatus.active[0].page > 0} · {syncStatus.active[0].page}쪽{:else if syncStatus.active.length > 1} · 게시판 {syncStatus.active.length}개{/if}</span>
    {:else if lastChecked}<span>마지막 확인 {checkedLabel(lastChecked)}</span>
    {:else if boards.length}<span>아직 가져온 적 없음</span>{/if}
  </p>
{/snippet}
{#snippet settingsButton()}
  <button class="source-item" class:active={page === 'settings'} aria-label="설정" aria-current={page === 'settings' ? 'page' : undefined} onclick={() => navigate('settings')}><Icon name="settings" size={17} /><span class="source-label">설정</span></button>
{/snippet}

<a class="skip-link" href="#main">본문으로 건너뛰기</a>
{#if showSetup && snapshot}
<SetupFlow {snapshot} {theme} {busy} {error} onsave={save} ontoggleextension={toggleExtension} onactivation={handleProactiveActivation} onfinish={finishSetup} />
{:else}
<div class="app-shell" class:phone-focusing={phone && focusRow && page !== 'focus'}>
  {#if !phone}
  <aside class="sidebar" aria-label="주 메뉴">
    <div class="brand"><span class="beat" aria-hidden="true"><i></i><i></i><i></i><i></i></span><span>Rhythm</span></div>
    <nav aria-label="기본 탐색">
      {@render navList(primaryNavigation)}
      {@render sourceGroupsNav()}
      <div class="sidebar-bottom">
        {@render focusButton('source-item focus-row')}
        {@render deviceSyncRow()}
        {@render syncLine()}
        {@render settingsButton()}
      </div>
    </nav>
  </aside>
  {/if}

  <main id="main" tabindex="-1" class:with-week-pane={weekPane}>
    <header class="page-header">{#if phone && page === 'settings' && paneOpen}<button class="phone-back" aria-label="설정 목록" onclick={() => void closePane()}><Icon name="back" size={22} /></button>{/if}<h1>{scopedGroup?.name ?? scopedBoard?.name ?? heading}</h1>{#if scopedGroup}<p>게시판 {boards.filter((board) => board.group === scopedGroup.id).length}개 · 받은 소식</p>{:else if scopedBoard}<p>{organizationLabel(scopedBoard.organization)} · 받은 소식</p>{/if}{#if page === 'today'}<p>{date}{#if summary}{' · '}읽지 않은 공지 {summary.unread.toLocaleString('ko-KR')}{#if summary.new_since_sync}{' · '}최근 동기화로 새 공지 {summary.new_since_sync.toLocaleString('ko-KR')}{/if}{/if}</p>{/if}</header>
    {#if !desktop && !loading}<div class="banner browser-notice" role="status"><Icon name="info" /><div><strong>데스크톱 앱에서 시작해 주세요</strong><p>브라우저에서는 화면만 둘러볼 수 있습니다. 설정 저장과 로컬 데이터 접근은 Rhythm 앱에서 사용할 수 있습니다.</p></div></div>{/if}
    {#if error}<div class="banner error" role="alert" transition:slide><Icon name="info" /><div><strong>작업을 완료하지 못했습니다</strong><p>{error}</p></div>{#if !snapshot && desktop}<button class="text-button" onclick={load}>다시 시도</button>{/if}</div>{/if}
    {#if restoreOutcome}<div class="banner" role="status" transition:slide><Icon name="info" /><div><strong>백업 복원을 마쳤습니다</strong><p>공지 {restoreOutcome.documents.toLocaleString('ko-KR')}건과 첨부 자료 {restoreOutcome.resources.toLocaleString('ko-KR')}개를 복원하고 무결성을 확인했습니다.{#if restoreOutcome.unavailable_resources} 백업 당시 내려받지 못한 첨부 자료 {restoreOutcome.unavailable_resources.toLocaleString('ko-KR')}개는 포함되지 않았습니다.{/if}{#if restoreOutcome.models_needing_reinstall} 사용할 수 없는 AI 모델 {restoreOutcome.models_needing_reinstall.toLocaleString('ko-KR')}개는 다시 설치해 주세요.{/if} {phone ? '바꾸기 전 자료는 이 휴대폰에 7일 동안 남았다가 지워집니다. 설정 → 데이터 및 정보에서 바로 지울 수 있습니다.' : '이전 데이터는 데이터 폴더에 복구용으로 보관되어 있습니다.'}</p></div><button class="text-button" onclick={() => restoreOutcome = null}>닫기</button></div>{/if}
    {#if desktop && availableUpdate && dismissedUpdate !== availableUpdate.version && page !== 'settings'}<div class="banner" role="status" transition:slide><Icon name="info" /><div><strong>Rhythm {availableUpdate.version} 버전을 설치할 수 있습니다</strong><p>설정 → 데이터 및 정보에서 내려받으면 업데이트 서명을 확인한 뒤 설치 여부를 묻습니다. 그 전에는 아무것도 바뀌지 않습니다.</p></div><button class="text-button" onclick={updateSettings}>업데이트 보기</button><button class="text-button" onclick={() => dismissedUpdate = availableUpdate?.version ?? ''}>나중에</button></div>{/if}
    <div class="save-notice" role="status" aria-live="polite">{#if notice}<span class="save-notice-body" transition:fly={{ y: 8 }}><Icon name="check" size={15} />{notice}</span>{/if}</div>

    {#if page === 'settings'}
      <div class="settings-layout" in:fade>
        {#if !phone || !paneOpen}
        <nav class="settings-nav" aria-label="설정 항목">
          <ul>
            {#each panes as item (item.id)}
              <li><button class="pane-item" id={phone ? `pane-item-${item.id}` : undefined} class:active={!phone && settingsPane === item.id} aria-current={!phone && settingsPane === item.id ? 'page' : undefined} onclick={() => void openPane(item.id)}><Icon name={item.icon} size={17} /><span>{item.label}</span>{#if phone}<Icon name="chevron" size={18} />{/if}</button></li>
            {/each}
          </ul>
        </nav>
        {/if}
        {#if !phone || paneOpen}
        <section class="settings-pane" aria-labelledby="settings-pane-title" aria-busy={busy || loading}>
          <h2 id="settings-pane-title" class="pane-title" tabindex="-1">{paneLabel}</h2>
          {#if loading}<p class="loading" role="status">저장된 설정을 불러오는 중입니다…</p>{/if}
          {#key settingsPane}<div in:fade>
          {#if settingsPane === 'general'}
            <div class="settings-group">
              <div class="settings-row"><span class="row-label">화면 테마</span><div class="segmented" role="group" aria-label="화면 테마">{#each themes as option}<button disabled={!snapshot || busy} class:selected={theme === option.id} aria-pressed={theme === option.id} onclick={() => save({ theme: option.id })}><Icon name={option.icon} size={15} />{option.label}</button>{/each}</div></div>
              <div class="settings-row"><span class="row-label">시간 표시<span class="row-detail">{clock.format === '12h' ? '오후 9:30' : '21:30'}</span></span><div class="segmented" role="group" aria-label="시간 표시">{#each clockFormats as option}<button disabled={!snapshot || busy} class:selected={clock.format === option.id} aria-pressed={clock.format === option.id} onclick={() => save({ clock_format: option.id })}>{option.label}</button>{/each}</div></div>
              <div class="settings-row"><span class="row-label">전원 모드<Hint label="전원 모드">사이버캠퍼스 자동 동기화 간격에 적용됩니다. 절전은 60분마다, 균형은 30분, 성능은 15분마다 확인합니다. 학교 게시판 공지 피드는 전원 모드와 관계없이 30분마다 받습니다.</Hint></span><div class="segmented" role="group" aria-label="전원 모드">{#each energyProfiles as option}<button disabled={!snapshot || busy} class:selected={snapshot?.settings.energy_profile === option.id} aria-pressed={snapshot?.settings.energy_profile === option.id} onclick={() => save({ energy_profile: option.id })}>{option.label}</button>{/each}</div></div>
            </div>
            <div class="settings-group">
              <div class="settings-row"><span class="row-label">초기 설정<Hint label="초기 설정">처음 실행할 때 본 설정 단계를 다시 엽니다. 현재 설정을 그대로 보여 주며 아무것도 초기화하지 않습니다.</Hint></span><button class="button secondary small" disabled={!snapshot || busy} onclick={openSetup}>다시 실행</button></div>
            </div>
          {:else if settingsPane === 'extensions'}
            {#if snapshot}<ExtensionSettings extensions={snapshot.extensions} {busy} ontoggle={toggleExtension} />
            {:else if !loading}<p class="muted">데스크톱 앱에서 확장 기능을 켤 수 있습니다.</p>{/if}
          {:else if settingsPane === 'planner'}
            <AvailabilitySettings {desktop} semester={enabled.has('semester')} />
            <ProactiveSettings {desktop} part="replan" onopen={openProactiveDocument} onactivation={handleProactiveActivation} />
          {:else if settingsPane === 'semester'}
            <SemesterSettings {desktop} planner={enabled.has('planner')} cybercampus={enabled.has('cybercampus')} campus={enabled.has('campus')} capture={planning && enabled.has('assistant')} onassistant={() => void openSettings('assistant')} onextensions={() => void openSettings('extensions')} oncybercampus={() => void openSettings('cybercampus')}
              onexamprep={planning ? (request) => examRequest = request : undefined} />
          {:else if settingsPane === 'assistant'}
            <AssistantSettings {desktop} />
          {:else if settingsPane === 'boards'}
            {#if desktop}<FeedSettings enabled={noticesEnabled} />{/if}
            <SourceSettings enabled={noticesEnabled} extension="sogang_notices" />
          {:else if settingsPane === 'cybercampus'}
            <SourceSettings enabled={enabled.has('cybercampus')} extension="cybercampus" />
          {:else if settingsPane === 'campus'}
            <CampusSettings {desktop} onextensions={() => void openSettings('extensions')} />
          {:else if settingsPane === 'ai'}
            <AiSettings {desktop} />
          {:else if settingsPane === 'personalization'}
            <PersonalizationSettings {desktop} />
          {:else if settingsPane === 'device-sync'}
            <DeviceSyncSettings {desktop} onupdate={updateSettings} />
          {:else if settingsPane === 'notifications'}
            <ProactiveSettings {desktop} part="background" onopen={openProactiveDocument} onactivation={handleProactiveActivation} />
            <ProactiveSettings {desktop} part="notifications" planner={enabled.has('planner')} onopen={openProactiveDocument} onactivation={handleProactiveActivation} />
          {:else}
            <div class="settings-group">
              <div class="settings-row"><span class="row-label"><label for="auto-trash">오래된 공지 정리</label><Hint label="오래된 공지 정리">게시일이 선택한 기간보다 오래된 공지를 휴지통으로 옮깁니다. 저장한 공지는 옮기지 않습니다. 휴지통의 공지는 내용이 그대로 남아 언제든 복원할 수 있고, 저절로 영구 삭제되지 않습니다. 설정을 바꿀 때, 동기화가 끝날 때, 앱이 열려 있는 동안 1시간마다 확인합니다.</Hint></span><select id="auto-trash" value={snapshot?.settings.auto_trash_months ?? 0} disabled={!snapshot || busy} onchange={(event) => save({ auto_trash_months: Number(event.currentTarget.value) as AutoTrashMonths })}>{#each autoTrashChoices as choice}<option value={choice.months}>{choice.label}</option>{/each}</select></div>
            </div>
            <div class="settings-group">
              <div class="settings-row"><span class="row-label">로컬 데이터<Hint label="로컬 데이터">프로필, 관심사, 피드백과 공지는 이 기기의 SQLite{#if snapshot} (스키마 {snapshot.storage.schema_version}){/if}에 저장합니다. {privacyText.off} {privacyText.sent} {privacyText.kept} 사용 정보는 수집하지 않습니다.{#if snapshot}<code class="popover-code">{snapshot.storage.path}</code>{/if}</Hint></span><span class="value">{snapshot ? storageSize(snapshot.storage.bytes) : '—'}</span></div>
            </div>
            <BackupSettings {desktop} />
            <UpdaterSettings {desktop} />
          {/if}
          </div>{/key}
        </section>
        {/if}
      </div>
    {:else if page === 'focus'}
      <FocusView request={focusRequest} live={focus} now={focusNow} stale={focusLeftOpen} seats={enabled.has('studium')} onchange={focusChanged} onreload={readFocus}
        onkeep={(id) => { if (focusLeftOpen === id) focusLeftOpen = null; }} ontoday={() => void navigate('today')} />
    {:else if page === 'todos'}
      <PlannerTasks {desktop} enabledSources={sources.filter((item) => item.extension && enabled.has(item.extension)).map((item) => item.id)} ai={enabled.has('ai')}
        onsettings={() => openSettings('planner')} onchange={() => plannerRevision++} {planned} onplan={planning ? openPlan : undefined}
        onfocus={planning ? (session) => { focusChanged(session); openFocus(session); } : undefined}
        ontasks={enabled.has('cybercampus') ? () => void navigate('tasks') : undefined}
        onnotes={planning ? (task) => openNotes({ kind: 'task', id: task.id, title: task.title, task: $state.snapshot(task) }) : undefined}
        capture={planning && enabled.has('assistant')} onassistant={() => void openSettings('assistant')}
        oncalendar={enabled.has('calendar') ? (prefill) => void openCalendar(prefill.todo.day, prefill) : undefined} />
    {:else if page === 'notes'}
      <NotesView {desktop} request={notesRequest} onrequested={() => notesRequest = null} revision={synced} />
    {:else if page === 'tasks'}
      <CybercampusTasks {desktop} revision={synced} onsettings={() => openSettings('cybercampus')} onplan={planning ? openPlan : undefined} onnotice={(id) => void openArchivedNotice(id)}
        oncalendar={enabled.has('calendar') ? (prefill) => void openCalendar(prefill.todo.day, prefill) : undefined} />
    {:else if page === 'studium'}
      <StudiumView {desktop} activation={studiumActivation} proactiveEnabled={enabled.has('proactive')} {planning} onactivation={handleProactiveActivation} onsettings={() => openSettings(enabled.has('proactive') ? 'notifications' : 'extensions')} />
    {:else}
      <ArchiveView {page} {desktop} {enabled} onsetup={openSetup} onextensions={() => openSettings('extensions')} {sourceRequest} activation={proactiveActivation} onactivationhandled={() => proactiveActivation = null} openRequest={noticeRequest} onopenhandled={() => noticeRequest = null} onsettings={(pane) => openSettings(pane ?? 'extensions')}
        onsourcechange={(id) => activeSource = id}
        onweekpane={(visible) => weekPane = visible}
        ontasks={() => void navigate('tasks')}
        onplan={planning ? openPlan : undefined}
        onexamprep={planning ? (request) => examRequest = request : undefined}
        onfocus={(session) => { focusChanged(session); openFocus(session); }}
        focusSession={focusRow}
        onopenfocus={() => openFocus()}
        {blockPoint}
        onblockpointed={() => blockPoint = null}
        {replanPoint}
        onreplanpointed={() => replanPoint = null}
        {syncReplan}
        onsyncreplan={(id) => syncReplan = id === null ? [] : syncReplan.filter((item) => item !== id)}
        syncTerms={syncTerms && enabled.has('semester')}
        onsyncterms={() => syncTerms = false}
        {plannerRevision}
        {synced}
        {calendarRequest}
        oncalendar={(day, prefill) => void openCalendar(day, prefill)}
        oncontext={(context) => { if (context.summary) summary = context.summary; if (context.sources) sources = context.sources; if (context.groups) sourceGroups = context.groups; syncStatus = context.status; }} />
    {/if}
  </main>
  {#if phone}
    {@const syncAlert = deviceSync && sidebarAlert(deviceSync) ? `기기 동기화 ${attentionLabel(deviceSync)}` : ''}
    <div class="phone-dock">
      {#if page !== 'focus'}{@render focusButton('phone-focus')}{/if}
      <nav class="phone-tabs" aria-label="기본 탐색">
        <ul style:--tabs={tabs.length + 1}>
          {#each tabs as item (item.id)}
            {@const count = navCount(item.id)}
            {@const current = page === item.id && !activeSource}
            <li><button class="phone-tab" class:active={current} aria-label={item.label} aria-current={current ? 'page' : undefined} aria-describedby={count ? `tab-count-${item.id}` : undefined} onclick={() => navigate(item.id)}>
              <span class="phone-tab-mark"><Icon name={item.id === 'studium' ? 'boards' : item.id} size={22} />{#if count}<span class="phone-tab-count" aria-hidden="true">{count.count > 99 ? '99+' : count.count}</span>{/if}</span>
              <span class="phone-tab-label">{item.label}</span>
              {#if count}<span class="sr-only" id={`tab-count-${item.id}`}>{count.label} {count.count}개</span>{/if}
            </button></li>
          {/each}
          <li><button class="phone-tab" class:active={moreCurrent} aria-label="더 보기" aria-current={moreCurrent ? 'true' : undefined} aria-haspopup="dialog" aria-expanded={moreOpen} aria-describedby={syncAlert ? 'more-alert' : undefined} onclick={() => moreOpen = true}>
            <span class="phone-tab-mark"><Icon name="more" size={22} />{#if syncAlert}<span class="phone-tab-alert" aria-hidden="true"></span>{/if}</span>
            <span class="phone-tab-label">더 보기</span>
            {#if syncAlert}<span class="sr-only" id="more-alert">{syncAlert}</span>{/if}
          </button></li>
        </ul>
      </nav>
    </div>
    {#if moreOpen}
      <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions (A tap on the dimmed backdrop closes the sheet; Escape and 닫기 do from the keyboard.) -->
      <dialog class="more-sheet" aria-labelledby="more-title" bind:this={moreSheet} {@attach showSheet}
        oncancel={(event) => { event.preventDefault(); closeMore(); }} onclose={() => moreOpen = false}
        onclick={(event) => { if (event.target === event.currentTarget) closeMore(); }}>
        <div class="more-sheet-body" in:fly={{ y: 24 }}>
          <div class="more-sheet-head"><h2 id="more-title">더 보기</h2><button class="more-sheet-close" aria-label="닫기" onclick={closeMore}><Icon name="close" size={20} /></button></div>
          <nav aria-label="더 보기 메뉴">
            {#if moreItems.length}{@render navList(moreItems)}{/if}
            {@render sourceGroupsNav()}
            <div class="more-sheet-bottom">
              {@render deviceSyncRow()}
              {@render syncLine()}
              {@render settingsButton()}
            </div>
          </nav>
        </div>
      </dialog>
    {/if}
  {/if}
  {#if planRequest && planning}
    <PlanFlow request={planRequest} onclose={() => planRequest = null} onapproved={() => { plannerRevision++; planned++; }} onscheduled={() => { plannerRevision++; planned++; }}
      ontodos={() => { planRequest = null; void navigate('todos'); }} ontoday={() => { planRequest = null; void navigate('today'); }}
      onsettings={() => { planRequest = null; void openSettings('planner'); }} withAssistant={enabled.has('assistant')} onassistant={() => { planRequest = null; void openSettings('assistant'); }} />
  {/if}
  {#if examRequest && planning}
    <ExamPrepFlow request={examRequest} onclose={() => examRequest = null} onprepared={() => { plannerRevision++; planned++; }} onscheduled={() => { plannerRevision++; planned++; }}
      ontodos={() => { examRequest = null; void navigate('todos'); }} ontoday={() => { examRequest = null; void navigate('today'); }}
      onsettings={() => { examRequest = null; void openSettings('planner'); }} />
  {/if}
</div>
{/if}
