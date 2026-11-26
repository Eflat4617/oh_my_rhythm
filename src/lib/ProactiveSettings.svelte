<script lang="ts">
  import { onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { BackgroundStatus, DevicePushStatus, LifecycleStatus, NotificationAuthorization, NotificationSchedule, PlatformCapabilities, ProactiveActivation, ProactiveHistoryItem, ProactiveSettings as Settings, ProactiveSnapshot, ServerChecks, ServerChecksInput } from './types';
  import { archiveError, timeOptions } from './archive-format';
  import { clock } from './clock.svelte';
  import TimeField from './TimeField.svelte';
  import { confirmAction } from './confirm';
  import { isAndroid, isLinux, isWindows } from './platform';
  import { backgroundStatus, openAndroidSettings, setBackground, type AndroidSettingsPage } from './phone-system';
  import { pushStatus, setPush } from './phone-push';
  import { readServerChecks, saveServerChecks } from './server-checks';
  import { deviceSyncError } from './device-sync';
  import Icon from './Icon.svelte';
  import Hint from './Hint.svelte';

  // Background (lifecycle and scheduler) and notifications share one snapshot but live in separate panes.
  // `compact` (the setup flow) leaves out live status, pause and history.
  // `planner` (the planner extension is on) adds the 블록 시작 전 알림 switch to the notifications part, and
  // outside the setup flow the 다시 맞추기 제안 알림 one. The `replan` part (설정 › 계획) holds only the
  // 다시 맞추기 제안 자동으로 찾기 switch.
  let { desktop, part, compact = false, planner = false, onopen, onactivation }: { desktop: boolean; part: 'background' | 'notifications' | 'replan'; compact?: boolean; planner?: boolean; onopen: (documentId: number, revisionId: number, eventId: number, attemptCount?: number, eventIds?: number[]) => void; onactivation: (activation: ProactiveActivation) => void } = $props();
  const historyPreview = 10;
  // The phone (PHASE6-PLAN §2.3–2.4): no tray, login start or hidden start, and Android stops an app
  // it sends to the background, so what the loop checks (new notices, seats, 다시 맞추기, overload)
  // runs only while the app is open, unless 백그라운드에서 계속 실행 (B33) keeps it running with a
  // foreground service; the background pane says what that changes and what Android still limits.
  // Timed alerts (blocks, todos) are the OS's scheduled ones there (B31): the notifications pane says
  // how many the OS holds and whether they can come late, and opens Android's settings when the
  // permission or exact alarms are refused.
  // A Rhythm 계정's device (PHASE8-PLAN §2.6, §2.8; B38, N5, C36): the account's server detects
  // 다시 맞추기, so the replan part shows its switch (서버가 확인합니다); on a phone the notifications
  // part adds 서버에서 휴대폰 알림 받기 (off by default), whose registration carries this pane's
  // sensitivity and quiet hours. Without a server none of it shows (DECISIONS U41⑥).
  const phone = isAndroid;
  let checks = $state<ServerChecks | null>(null);
  let onServer = $derived(checks?.on_server === true);
  // device_sync_push_status, read on a logged-in phone's notifications pane; null before it is read or
  // when it could not be.
  let push = $state<DevicePushStatus | null>(null);
  let pushRead = $state(false);
  let serverPush = $derived(phone && onServer && push?.enabled === true);
  // The account's server pushes the shared feed's new notices too (`serve --feed`, E1), as it said.
  let feedOnServer = $derived(onServer && checks?.feed_alerts === true);
  // What the account's server announces to its phones.
  let serverNews = $derived(feedOnServer
    ? '다시 맞추기 제안, 과부하 주, 학교 게시판의 새 공지, 서버가 가져온 사이버캠퍼스의 새 공지와 과제'
    : '다시 맞추기 제안, 과부하 주, 서버가 가져온 사이버캠퍼스의 새 공지와 과제');
  let data = $state<ProactiveSnapshot | null>(null);
  let lifecycle = $state<LifecycleStatus | null>(null);
  let notificationAuthorization = $state<NotificationAuthorization>('unknown');
  let capabilities = $state<PlatformCapabilities | null>(null);
  // notification_schedule_status, read on the phone's notifications pane outside the setup flow; null
  // before it is read or when it could not be.
  let schedule = $state<NotificationSchedule | null>(null);
  let scheduleRead = $state(false);
  // background_status, read on the phone's background pane outside the setup flow; null before it is
  // read or when it could not be.
  let background = $state<BackgroundStatus | null>(null);
  let backgroundRead = $state(false);
  // Android's settings were opened from here: coming back reads the pane again.
  let returning = false;
  let loading = $state(true);
  let busy = $state(false);
  let error = $state('');
  let notice = $state('');
  let historyBusy = $state(false);
  let showAllHistory = $state(false);

  // The notifications part follows a lifecycle change made in the background part of the same pane, which is
  // another instance of this component: its save() then sends the login choice just made, not the one it read
  // when it opened, and on Linux it says what closing the window does (lifecycleNote).
  onMount(() => {
    const changed = (event: Event) => { lifecycle = (event as CustomEvent<LifecycleStatus>).detail; };
    window.addEventListener('rhythm:lifecycle', changed);
    return () => window.removeEventListener('rhythm:lifecycle', changed);
  });

  function authorizationStatus(value: string): NotificationAuthorization {
    if (value === 'authorized' || value === 'provisional' || value === 'ephemeral' || value === 'granted') return 'granted';
    if (value === 'denied' || value === 'not_determined' || value === 'unavailable') return value;
    return 'unknown';
  }

  onMount(() => {
    if (desktop) void load(); else loading = false;
    if (!phone || !desktop || compact) return;
    // Back from Android's settings, or from the background, what Android holds may have changed.
    const visible = () => {
      if (document.visibilityState !== 'visible' || loading) return;
      if (returning) { returning = false; void load(); }
      else if (part === 'background' && backgroundRead) void readBackground();
    };
    document.addEventListener('visibilitychange', visible);
    return () => document.removeEventListener('visibilitychange', visible);
  });

  async function load() {
    loading = true;
    error = '';
    try {
      const [snapshot, status, history] = await Promise.all([
        invoke<ProactiveSnapshot>('proactive_snapshot'),
        invoke<LifecycleStatus>('lifecycle_status'),
        part === 'notifications' && !compact ? invoke<ProactiveHistoryItem[]>('proactive_history', { limit: 200 }) : Promise.resolve([]),
      ]);
      data = { ...snapshot, history };
      lifecycle = status;
      if (part === 'notifications') {
        try { notificationAuthorization = authorizationStatus(await invoke<string>('notification_authorization')); }
        catch { notificationAuthorization = 'unavailable'; }
      }
      try { capabilities = await invoke<PlatformCapabilities>('platform_capabilities'); }
      catch { capabilities = null; }
      if (part === 'notifications' && phone && !compact) await readSchedule();
      if (part === 'background' && phone && !compact) await readBackground();
      if (part !== 'background' && !compact) {
        checks = await readServerChecks();
        if (part === 'notifications' && phone && checks?.on_server) await readPush();
      }
      if (snapshot.pending_activation) {
        onactivation(snapshot.pending_activation);
      }
    } catch (reason) { error = archiveError(reason); }
    finally { loading = false; }
  }

  // What the OS holds of the reminders the app scheduled with it. Only read; it asks nothing.
  async function readSchedule() {
    try { schedule = await invoke<NotificationSchedule>('notification_schedule_status'); }
    catch { schedule = null; }
    scheduleRead = true;
  }

  // The 예약된 알림 row's words: the count, or why nothing is scheduled (nothing is while
  // notifications or the permission are off).
  function scheduleLabel(held: NotificationSchedule | null): string {
    if (!held) return '예약된 알림 수를 확인하지 못했습니다.';
    if (held.scheduled > 0) return `${held.scheduled}개`;
    if (!data?.settings.notifications_enabled) return '알림이 꺼져 있어 예약한 알림이 없습니다.';
    if (notificationAuthorization !== 'granted') return '알림 권한이 없어 예약한 알림이 없습니다.';
    return '앞으로 7일 동안 예약한 알림이 없습니다.';
  }

  // What this build, the phone and the account's server allow for server push (asks the server).
  async function readPush() {
    try { push = await pushStatus(); }
    catch { push = null; }
    pushRead = true;
  }

  // The 서버에서 휴대폰 알림 받기 row's words.
  function pushLabel(state: DevicePushStatus | null): string {
    if (!state) return '서버 알림 상태를 확인하지 못했습니다. 잠시 뒤 다시 열어 주세요.';
    if (!state.available) return state.reason ?? '이 휴대폰에서는 서버 알림을 받을 수 없습니다.';
    if (!state.enabled) return `꺼져 있습니다. 켜면 앱을 닫아 두어도 계정 서버가 확인한 소식(${serverNews})을 이 휴대폰에 알립니다.`;
    if (state.registered === false) return '켜져 있지만 계정 서버에 이 휴대폰의 등록이 없습니다. 껐다가 다시 켜 주세요.';
    const reach = state.registered === null ? ' 지금은 계정 서버에 닿지 않아 등록을 확인하지 못했습니다.' : '';
    return `켜져 있습니다. 앱을 닫아 두어도 계정 서버가 확인한 소식을 이 휴대폰에 알리고, 위의 알림 민감도와 방해 금지 시간을 서버도 따릅니다.${reach}`;
  }

  // On: the notification permission first (without it Android shows nothing), then the registration.
  // Off: the server forgets this phone, and its token and keys go.
  async function togglePush() {
    if (busy || !push?.available) return;
    const enabled = !push.enabled;
    busy = true;
    error = '';
    notice = '';
    try {
      if (enabled && notificationAuthorization !== 'granted') {
        const result = await invoke<{ status: string }>('notification_request_permission');
        notificationAuthorization = authorizationStatus(result.status);
        if (notificationAuthorization !== 'granted') {
          error = '알림 권한이 없어 서버 알림을 켜지 않았습니다. Android 설정에서 Rhythm의 알림을 허용한 뒤 다시 켜 주세요.';
          return;
        }
        try { capabilities = await invoke<PlatformCapabilities>('platform_capabilities'); }
        catch { /* The last answer stays. */ }
      }
      push = await setPush(enabled);
      notice = enabled ? '서버에서 휴대폰 알림 받기를 켰습니다.' : '서버에서 휴대폰 알림 받기를 껐습니다. 계정 서버에서 이 휴대폰의 등록을 지웠습니다.';
      // Turning it on turns the account's server alerts on.
      if (enabled) checks = await readServerChecks();
    } catch (reason) {
      error = deviceSyncError(reason);
      await readPush();
    } finally { busy = false; }
  }

  // One of the account's switches (서버가 확인합니다), over what is stored now.
  async function setServerCheck(change: Partial<ServerChecksInput>, done: string) {
    if (busy || !checks?.on_server) return;
    busy = true;
    error = '';
    notice = '';
    try {
      checks = await saveServerChecks(change);
      notice = done;
    } catch (reason) {
      error = deviceSyncError(reason);
      checks = await readServerChecks();
    } finally { busy = false; }
  }

  async function readBackground() {
    try { background = await backgroundStatus(); }
    catch { background = null; }
    backgroundRead = true;
  }

  // The 백그라운드에서 계속 실행 row's words: what turning it on changes, or what it does now.
  function backgroundLabel(state: BackgroundStatus | null): string {
    if (!state) return '백그라운드 실행 상태를 확인하지 못했습니다.';
    if (!state.enabled) return '꺼져 있어 앱이 열려 있을 때만 확인합니다. 켜면 다른 앱으로 가거나 화면을 꺼도 Android가 앱을 멈추지 않아 공지 피드와 자동 확인, 새 공지·열람실 좌석·다시 맞추기 알림이 계속 동작합니다. 그동안 알림 영역에 ‘백그라운드에서 실행 중’ 알림이 떠 있고 배터리를 더 씁니다.';
    if (state.running) return '실행 중입니다. 다른 앱으로 가거나 화면을 꺼도 확인과 알림이 계속되고, 알림 영역의 ‘백그라운드에서 실행 중’을 누르면 앱이 열립니다.';
    if (state.stopped === 'timeout') {
      const at = state.stopped_at ? localTimestamp(state.stopped_at, '') : '';
      return `Android가 하루 실행 한도(${state.daily_limit_hours ?? 6}시간)에 이르러 ${at ? at + '에 ' : ''}멈췄습니다. 앱을 열면 다시 실행합니다.`;
    }
    if (state.stopped === 'refused') return 'Android가 백그라운드 실행을 시작하지 못하게 했습니다. 앱을 연 채로 스위치를 껐다가 다시 켜 보세요.';
    return '켜져 있지만 지금은 실행 중이 아닙니다. 앱을 다시 열면 시작합니다.';
  }

  // What Android still limits while it is on (PHASE6-PLAN §2.4, B33).
  function backgroundLimits(state: BackgroundStatus | null): string {
    const daily = state?.daily_limit_hours ? `Android는 하루에 백그라운드에서 모두 ${state.daily_limit_hours}시간까지만 실행하게 하므로, 그동안 앱을 열지 않으면 멈추고 앱을 열면 다시 이어 갑니다. ` : '';
    return `화면이 꺼져 있으면 ${state?.wake_minutes || 15}분마다 깨어나 확인합니다. ${daily}최근 앱 화면에서 Rhythm을 밀어 닫거나 휴대폰을 다시 켜면 멈추고, 앱을 다시 열면 시작합니다.`;
  }

  async function toggleBackground() {
    if (busy || !background) return;
    busy = true;
    error = '';
    notice = '';
    const enabled = !background.enabled;
    try {
      background = await setBackground(enabled);
      notice = enabled ? (background.running ? '백그라운드에서 계속 실행을 켰습니다.' : '') : '백그라운드에서 계속 실행을 껐습니다.';
    } catch (reason) {
      error = archiveError(reason);
      await readBackground();
    } finally { busy = false; }
  }

  // The app's page of Android's settings; coming back to the app reads the pane again.
  async function openSettings(target: AndroidSettingsPage) {
    if (busy) return;
    busy = true;
    error = '';
    notice = '';
    try {
      await openAndroidSettings(target);
      returning = true;
      notice = target === 'notifications' ? 'Android 설정에서 Rhythm의 알림을 허용하고 돌아오면 다시 확인합니다.' : 'Android 설정에서 ‘알람 및 리마인더’를 허용하고 돌아오면 다시 확인합니다.';
    } catch (reason) { error = archiveError(reason); }
    finally { busy = false; }
  }

  // Linux notifications come only while Rhythm runs (DECISIONS D79), and without the tray closing the window ends it.
  function lifecycleNote(state: LifecycleStatus): string {
    if (state.tray_available && state.close_to_background) return '알림은 Rhythm이 실행 중일 때만 옵니다. 창을 닫아도 트레이에서 계속 실행되는 동안 알림이 오고, 앱을 끝내면 멈춥니다.';
    if (state.tray_available) return '알림은 Rhythm이 실행 중일 때만 옵니다. 지금은 창을 닫으면 앱이 끝나 알림도 멈춥니다. 백그라운드의 ‘창을 닫아도 계속 실행’을 켜면 창을 닫아도 알림이 옵니다.';
    return '알림은 Rhythm이 실행 중일 때만 옵니다. 이 기기에서는 시스템 트레이를 쓸 수 없어, 창을 닫으면 앱이 끝나고 알림도 멈춥니다.';
  }

  function authorizationLabel(status: NotificationAuthorization) {
    return ({ granted: '허용됨', denied: '거부됨', not_determined: isWindows ? '연결 확인 필요' : '아직 결정되지 않음', unknown: '확인할 수 없음', unavailable: '이 환경에서 사용할 수 없음' })[status];
  }

  // macOS shows its permission prompt only on this explicit request.
  async function requestNotificationPermission() {
    if (busy) return;
    busy = true;
    error = '';
    notice = '';
    try {
      const result = await invoke<{ status: string }>('notification_request_permission');
      notificationAuthorization = authorizationStatus(result.status);
      notice = notificationAuthorization === 'granted' ? '알림 권한을 허용했습니다.' : '';
      // On the phone the notifications' availability and its sentence follow the permission: read them again.
      if (phone) {
        try { capabilities = await invoke<PlatformCapabilities>('platform_capabilities'); }
        catch { /* The last answer stays. */ }
      }
    } catch (reason) {
      notificationAuthorization = 'unavailable';
      error = archiveError(reason);
    } finally { busy = false; }
  }

  async function testNotificationConnection() {
    if (busy || notificationAuthorization !== 'not_determined') return;
    busy = true;
    error = '';
    notice = '';
    try {
      const result = await invoke<{ status: string; test_notification_requested: boolean }>('notification_request_permission');
      await load();
      notice = result.test_notification_requested
        ? 'Windows에 시험 알림 표시를 요청했습니다. 실제 화면 표시 여부는 확인하지 못했습니다.'
        : '시험 알림을 요청하지 못했습니다. Windows 알림 상태를 확인해 주세요.';
    } catch (reason) { error = archiveError(reason); }
    finally { busy = false; }
  }

  async function save(patch: Partial<Settings>) {
    if (!data || busy) return;
    busy = true;
    error = '';
    notice = '';
    try {
      // The background and notification parts can share a pane; merging into
      // freshly read settings keeps one part from undoing the other's change.
      const current = await invoke<ProactiveSnapshot>('proactive_snapshot');
      // Reading the snapshot hands over a pending notification click.
      if (current.pending_activation) onactivation(current.pending_activation);
      const settings = { ...current.settings, ...patch,
        // Login registration is reconciled with the OS only by its lifecycle command.
        launch_at_login: lifecycle?.launch_at_login ?? current.settings.launch_at_login };
      data = await invoke<ProactiveSnapshot>('proactive_save', { settings });
      notice = '설정을 저장했습니다.';
    } catch (reason) { error = archiveError(reason); }
    finally { busy = false; }
  }

  async function setLifecycle(command: string, enabled: boolean) {
    if (busy) return;
    busy = true;
    error = '';
    notice = '';
    try {
      lifecycle = await invoke<LifecycleStatus>(command, { enabled });
      window.dispatchEvent(new CustomEvent('rhythm:lifecycle', { detail: lifecycle }));
      // Lifecycle setters persist these fields. Refresh the scheduler snapshot to
      // keep its full-settings payload synchronized with the authoritative value.
      data = await invoke<ProactiveSnapshot>('proactive_snapshot');
      notice = '시작 및 종료 설정을 저장했습니다.';
    } catch (reason) { error = archiveError(reason); }
    finally { busy = false; }
  }

  async function clearHistory() {
    if (!data || busy || historyBusy) return;
    error = '';
    notice = '';
    let confirmed: boolean;
    try {
      confirmed = await confirmAction('표시된 알림 기록을 모두 지울까요? 지운 기록은 되돌릴 수 없습니다.\n\n보관한 공지와 알림 설정은 그대로이며, 같은 공지를 다시 알리지 않도록 하는 중복 방지 정보와 최근 알림 횟수 제한도 유지됩니다.', '기록 비우기');
    } catch (reason) {
      error = `${archiveError(reason)} 확인 창을 열지 못해 기록을 비우지 않았습니다.`;
      return;
    }
    if (!confirmed || historyBusy) return;
    historyBusy = true;
    try {
      data = await invoke<ProactiveSnapshot>('proactive_clear_history');
      notice = '알림 기록을 비웠습니다.';
    } catch (reason) { error = archiveError(reason); }
    finally { historyBusy = false; }
  }

  function historyLabel(item: ProactiveHistoryItem) {
    const state: Record<string, string> = { pending: '대기 중', claimed: '처리 중', attempted: '운영체제에 전달 요청 · 수신 확인 안 됨', deferred: '나중에 전달 예정', delivered: '알림을 열었음', suppressed: '기준 미달', failed: '실패' };
    return `${item.event_type === 'new' ? '새 공지' : '수정된 공지'} · ${state[item.state] ?? item.state}`;
  }

  function outcomeLabel(value: string | null) {
    return ({ success: '완료', partial: '일부 완료', skipped: '건너뜀', failure: '실패', cancelled: '중단' } as Record<string, string>)[value ?? ''] ?? '';
  }
  function localTimestamp(value: string | null, fallback = '기록 없음') {
    if (!value) return fallback;
    const date = new Date(value);
    return Number.isNaN(date.getTime()) ? value : new Intl.DateTimeFormat('ko-KR', { year: '2-digit', month: '2-digit', day: '2-digit', ...timeOptions(clock.format) }).format(date);
  }
</script>

<div id={part} class="proactive-settings" aria-busy={loading || busy || historyBusy}>
  {#if error}<p role="alert" class="archive-error">{error}</p>{/if}
  <p class="archive-feedback" role="status" aria-live="polite">{notice}</p>
  {#if !desktop}
    <p class="muted">브라우저 미리보기에서는 설정을 저장하거나 운영체제 기능을 확인할 수 없습니다.</p>
  {:else if loading}
    <p class="loading" role="status">설정을 불러오는 중입니다…</p>
  {:else if data && lifecycle && part === 'background'}
    {@const trayName = isWindows ? '알림 영역 아이콘' : isLinux ? '트레이 아이콘' : '메뉴 막대 아이콘'}
    {#if phone}
    <h3 class="settings-group-title">백그라운드</h3>
    <div class="settings-group">
      {#if compact}
      <!-- The setup flow leaves it off (its line says the phone checks while the app is open); 설정 turns it on. -->
      <div class="settings-row"><span class="row-label">백그라운드에서 계속 실행<span class="row-detail" id="phone-background">처음 설정에서는 켜지 않습니다. 켜면 다른 앱으로 가거나 화면을 꺼도 확인과 알림이 계속되며, 나중에 설정 › 알림·백그라운드에서 켤 수 있습니다.</span></span><button class="switch" role="switch" aria-label="백그라운드에서 계속 실행" aria-checked="false" aria-describedby="phone-background" disabled><span></span></button></div>
      {:else}
      <div class="settings-row"><span class="row-label">백그라운드에서 계속 실행<Hint label="백그라운드에서 계속 실행">Android 알림 영역에 ‘백그라운드에서 실행 중’ 알림을 띄워 두고 앱이 멈추지 않게 합니다. 이 휴대폰에만 적용되며 백업이나 기기 동기화로 옮겨 가지 않습니다. 끄면 알림이 사라지고 앱이 열려 있을 때만 확인합니다.</Hint><span class="row-detail" id="phone-background">{backgroundLabel(background)}</span>{#if capabilities?.notifications.available === false}<span class="row-detail" id="phone-background-permission">알림 권한이 없으면 실행 중 알림과 새 공지 알림이 보이지 않습니다. 알림의 ‘운영체제 알림 권한’에서 허용하세요.</span>{/if}</span><button class="switch" class:on={background?.enabled === true} role="switch" aria-label="백그라운드에서 계속 실행" aria-checked={background?.enabled === true} aria-describedby="phone-background" disabled={busy || background?.supported !== true} onclick={toggleBackground}><span></span></button></div>
      {/if}
    </div>
    {#if !compact}<p class="footnote" id="phone-background-limits">{backgroundLimits(background)}</p>{/if}
    {:else}
    <h3 class="settings-group-title">시작과 종료</h3>
    <div class="settings-group">
      <div class="settings-row"><span class="row-label">창을 닫아도 계속 실행<Hint label="창을 닫아도 계속 실행">창만 숨깁니다. {trayName}에서 다시 열 수 있습니다.</Hint>{#if !lifecycle.tray_available}<span class="row-detail" id="tray-availability">{capabilities?.tray?.reason ?? `${trayName}을 사용할 수 없어 켤 수 없습니다.`}</span>{/if}</span><button class="switch" class:on={lifecycle.close_to_background} role="switch" aria-label="창을 닫아도 백그라운드에서 실행" aria-checked={lifecycle.close_to_background} disabled={busy || !lifecycle.tray_available} onclick={() => setLifecycle('lifecycle_set_close_to_background', !lifecycle?.close_to_background)}><span></span></button></div>
      <div class="settings-row"><span class="row-label">로그인 시 자동 시작{#if capabilities?.autostart?.reason}<span class="row-detail" id="autostart-availability">{capabilities.autostart.reason}</span>{:else if lifecycle.autostart_enabled === null}<span class="row-detail">운영체제의 등록 상태를 확인할 수 없습니다.</span>{:else if lifecycle.launch_at_login !== lifecycle.autostart_enabled}<span class="row-detail">저장된 설정과 운영체제 등록 상태가 다릅니다. 운영체제 상태는 바꾸지 않았습니다.</span>{/if}</span><button class="switch" class:on={lifecycle.autostart_enabled === true} role="switch" aria-label="로그인 시 자동 시작" aria-checked={lifecycle.autostart_enabled === true} disabled={busy || lifecycle.autostart_enabled === null} onclick={() => setLifecycle('lifecycle_set_launch_at_login', !lifecycle?.autostart_enabled)}><span></span></button></div>
      <div class="settings-row"><span class="row-label">로그인 후 창 숨기기<Hint label="로그인 후 창 숨기기">로그인으로 실행될 때만 적용됩니다. 직접 앱을 열면 창이 보입니다.</Hint></span><button class="switch" class:on={lifecycle.start_hidden} role="switch" aria-label="로그인 후 창 숨기기" aria-checked={lifecycle.start_hidden} disabled={busy || !lifecycle.autostart_enabled} onclick={() => setLifecycle('lifecycle_set_start_hidden', !lifecycle?.start_hidden)}><span></span></button></div>
    </div>
    {/if}

    <div class="settings-group-title"><h3>자동 동기화</h3><Hint label="자동 동기화">{#if phone}앱이 열려 있는 동안, 그리고 ‘백그라운드에서 계속 실행’이 켜져 있으면 다른 앱으로 가거나 화면을 꺼도 사이버캠퍼스의 새 공지와 과제를 확인합니다. 학교 게시판 공지는 이 설정과 관계없이 그동안 공지 피드로 30분마다 받습니다. 그 밖에는 Android가 앱을 멈춰 확인하지 않습니다.{:else}앱이 실행 중일 때만 사이버캠퍼스의 새 공지와 과제를 확인합니다. 학교 게시판 공지는 이 설정과 관계없이 공지 피드로 30분마다 받습니다. 앱을 종료하면 멈추고, 잠자기 중에는 확인하지 않습니다.{/if} 전원 모드 기본값은 절전 60분, 균형 30분, 성능 15분이며, 간격을 직접 고르면 전원 모드와 관계없이 그 간격을 지킵니다.</Hint></div>
    <div class="settings-group">
      <div class="settings-row"><span class="row-label">새 공지 자동 확인</span><button class="switch" class:on={data.settings.scheduler_enabled} role="switch" aria-label="자동 동기화" aria-checked={data.settings.scheduler_enabled} disabled={busy} onclick={() => save({ scheduler_enabled: !data?.settings.scheduler_enabled, scheduler_paused: false })}><span></span></button></div>
      {#if !compact}<div class="settings-row"><span class="row-label">일시 중지</span><button class="switch" class:on={data.settings.scheduler_paused} role="switch" aria-label="자동 동기화 일시 중지" aria-checked={data.settings.scheduler_paused} disabled={busy || !data.settings.scheduler_enabled} onclick={() => save({ scheduler_paused: !data?.settings.scheduler_paused })}><span></span></button></div>{/if}
      <div class="settings-row"><label class="row-label" for="scheduler-interval">확인 간격</label><select id="scheduler-interval" value={String(data.settings.scheduler_interval_minutes)} disabled={busy || !data.settings.scheduler_enabled} onchange={(event) => save({ scheduler_interval_minutes: Number(event.currentTarget.value) })}><option value="0">전원 모드 기본값</option><option value="15">15분</option><option value="30">30분</option><option value="60">1시간</option><option value="120">2시간</option><option value="240">4시간</option><option value="720">12시간</option></select></div>
      {#if !compact}<div class="settings-row scheduler-status"><span class="row-label">상태<span class="row-detail">{data.scheduler.paused ? '일시 중지' : data.scheduler.enabled ? '사용 중' : '꺼짐'} · 최근 실행 {localTimestamp(data.scheduler.last_run_at, '없음')}{#if data.scheduler.last_outcome} ({outcomeLabel(data.scheduler.last_outcome)}){/if} · 다음 확인 {localTimestamp(data.scheduler.next_task_at, '예약 없음')} · 대기 중인 알림 {data.scheduler.pending_events}개</span>{#if data.scheduler.last_error}<span class="row-detail error-text">최근 오류: {archiveError(data.scheduler.last_error)} · 다음 확인 때 다시 시도합니다.</span>{/if}</span><button class="row-icon" type="button" aria-label="백그라운드 상태 새로고침" disabled={busy} onclick={load}><Icon name="refresh" size={15} /></button></div>{/if}
    </div>
  {:else if data && part === 'replan'}
    <h3 class="settings-group-title">다시 맞추기</h3>
    <div class="settings-group">
      {#if onServer && checks}
      <div class="settings-row"><span class="row-label">다시 맞추기 제안 자동으로 찾기<Hint label="다시 맞추기 제안 자동으로 찾기">Rhythm 계정에서는 계정 서버가 5분마다 계획한 블록이 약속과 겹치는지, 마감이 빠듯해졌는지, 할 일이 예상보다 빨리 끝나 시간이 남는지 살펴봅니다. 앱을 닫아 두어도 찾고, 찾은 제안은 기기 동기화로 이 기기의 오늘에 옵니다. 승인하기 전에는 아무것도 바뀌지 않고, 제안은 하루 2번까지입니다.</Hint><span class="row-detail" id="replan-on-server">서버가 확인합니다 · 이 계정의 모든 기기에 적용됩니다.</span></span><button class="switch" class:on={checks.replan_detection} role="switch" aria-label="다시 맞추기 제안 자동으로 찾기" aria-describedby="replan-on-server" aria-checked={checks.replan_detection} disabled={busy} onclick={() => void setServerCheck({ replanDetection: !checks?.replan_detection }, checks?.replan_detection ? '계정 서버가 다시 맞추기 제안을 찾지 않습니다.' : '계정 서버가 다시 맞추기 제안을 찾습니다.')}><span></span></button></div>
      {:else}
      <div class="settings-row"><span class="row-label">다시 맞추기 제안 자동으로 찾기<Hint label="다시 맞추기 제안 자동으로 찾기">앱이 열려 있는 동안 5분마다 계획한 블록이 약속과 겹치는지, 마감이 빠듯해졌는지, 할 일이 예상보다 빨리 끝나 시간이 남는지 살펴봅니다. 찾으면 오늘의 블록 위에 다시 맞춘 일정을 제안합니다. 승인하기 전에는 아무것도 바뀌지 않고, 제안은 하루 2번까지입니다.</Hint></span><button class="switch" class:on={data.settings.replan_detection === true} role="switch" aria-label="다시 맞추기 제안 자동으로 찾기" aria-checked={data.settings.replan_detection === true} disabled={busy} onclick={() => save({ replan_detection: data?.settings.replan_detection !== true })}><span></span></button></div>
      {/if}
    </div>
  {:else if data && part === 'notifications'}
    {@const scheduled = phone && capabilities?.notifications.supported === true}
    <div class="settings-group">
      <div class="settings-row"><span class="row-label">알림<Hint label="알림">공지 동기화와 알림은 별개입니다. 알림은 {phone ? 'Android 알림 설정과 방해 금지 모드' : isLinux ? '데스크톱의 알림 설정과 방해 금지 모드' : `${isWindows ? 'Windows 설정' : '시스템 권한'}, 집중 모드`}, 방해 금지 시간의 영향을 받으며, 권한을 허용해도 전달을 보장하지는 않습니다.</Hint>{#if !capabilities?.notifications.available || capabilities.notifications.reason}<span class="row-detail" id="notification-availability">{capabilities?.notifications.reason ?? '알림 사용 가능 여부를 확인하지 못했습니다.'}</span>{/if}</span><button class="switch" class:on={data.settings.notifications_enabled} role="switch" aria-label="알림 활성화" aria-checked={data.settings.notifications_enabled} disabled={busy || ((capabilities?.notifications.supported === false || (isWindows && (!capabilities?.notifications.available || notificationAuthorization !== 'granted'))) && !data.settings.notifications_enabled)} onclick={() => save({ notifications_enabled: !data?.settings.notifications_enabled })}><span></span></button></div>
      <div class="settings-row" aria-live="polite">
        <span class="row-label">운영체제 알림 권한<span class="row-detail">{authorizationLabel(notificationAuthorization)}</span>
          {#if isLinux && notificationAuthorization === 'granted'}<span class="row-detail">Linux에는 알림 권한 창이 없어, 데스크톱의 알림 서버가 응답하면 허용된 것으로 봅니다.</span>
          {:else if notificationAuthorization === 'denied'}<span class="row-detail">{phone ? 'Android 설정 → 앱 → Rhythm → 알림에서 허용한 뒤 새로고침하세요.' : isWindows ? 'Windows 설정 → 시스템 → 알림에서 Rhythm을 허용한 뒤 새로고침하세요.' : '시스템 설정의 알림에서 Rhythm을 허용한 뒤 새로고침하세요.'}</span>
          {:else if notificationAuthorization === 'unavailable'}<span class="row-detail">{phone ? '휴대폰 앱이 Android의 알림 권한 상태를 읽지 못했습니다. 잠시 뒤 새로고침해 주세요.' : isWindows ? 'Windows 알림 상태를 확인할 수 없습니다. 앱 설치 상태와 Windows 알림 설정을 확인하세요.' : isLinux ? '데스크톱의 알림 서버가 응답하지 않습니다. 알림 서비스를 확인한 뒤 새로고침하세요.' : '이 환경에서는 권한을 확인하거나 요청할 수 없습니다.'}</span>
          {:else if notificationAuthorization === 'unknown'}<span class="row-detail">운영체제가 상태를 알려주지 않았습니다. 전달은 확인되지 않았습니다.</span>{/if}
        </span>
        {#if isWindows && notificationAuthorization === 'not_determined'}<Hint label="시험 알림">Windows에 시험 알림을 한 번 요청해 연결을 확인합니다. 공지 알림을 켜지는 않습니다.</Hint><button class="button secondary small" type="button" disabled={busy} aria-label="시험 알림으로 연결 확인" onclick={testNotificationConnection}>시험 알림</button>
        {:else if !isWindows && notificationAuthorization === 'not_determined'}<Hint label="권한 요청">이 버튼을 누를 때만 {phone ? 'Android가 알림 권한을 묻습니다' : '운영체제 권한 요청 창이 뜹니다'}.</Hint>{/if}
        {#if phone && notificationAuthorization === 'denied'}<button class="button secondary small" type="button" disabled={busy} aria-label="Android 설정 열기: Rhythm 알림 허용" onclick={() => openSettings('notifications')}>설정 열기</button>{/if}
        <!-- Linux has no permission prompt: the state is the notification server's, read again with the refresh button. -->
        {#if !isWindows && !isLinux}<button class="button secondary small" type="button" disabled={busy || notificationAuthorization === 'unavailable'} aria-label="운영체제 알림 권한 요청" onclick={requestNotificationPermission}>권한 요청</button>{/if}
        <button class="row-icon" type="button" disabled={busy} aria-label="알림 권한 상태 새로고침" onclick={load}><Icon name="refresh" size={15} /></button>
      </div>
      <div class="settings-row"><label class="row-label" for="notification-sensitivity">알림 민감도</label><select id="notification-sensitivity" value={data.settings.notification_sensitivity} disabled={busy || !data.settings.notifications_enabled} onchange={(event) => save({ notification_sensitivity: event.currentTarget.value as Settings['notification_sensitivity'] })}><option value="important">중요한 공지만</option><option value="interested">관심 분야 공지</option><option value="all">모든 새 공지와 변경</option></select></div>
      {#if planner}<div class="settings-row"><span class="row-label">블록 시작 전 알림<Hint label="블록 시작 전 알림">계획한 블록이 시작하기 10분 전에 할 일 제목과 시각을 알립니다. {#if scheduled}휴대폰에서는 미리 예약해 두어 앱이 닫혀 있어도 옵니다. 방해 금지 시간이나 알림 횟수 제한에 걸리는 알림은 그 뒤로 미뤄 예약하고, 미룬 시각이 블록 시작을 넘으면 보내지 않습니다.{:else}방해 금지 시간이나 알림 횟수 제한으로 미뤄진 알림은 블록이 시작하면 보내지 않습니다.{/if} 알림을 누르면 오늘이 열립니다.</Hint></span><button class="switch" class:on={data.settings.block_reminders === true} role="switch" aria-label="블록 시작 전 알림" aria-checked={data.settings.block_reminders === true} disabled={busy || !data.settings.notifications_enabled} onclick={() => save({ block_reminders: data?.settings.block_reminders !== true })}><span></span></button></div>{/if}
      {#if phone && !compact && scheduleRead && schedule?.supported !== false}<div class="settings-row" aria-live="polite"><span class="row-label">예약된 알림<Hint label="예약된 알림">앞으로 7일 안의 블록 시작 전 알림과 할 일 알림을 64개까지 Android에 미리 맡겨 둡니다. 앱을 닫거나 휴대폰을 다시 켜도 예약은 남고, 알림이나 알림 권한을 끄면 지웁니다. 바꾼 설정과 계획은 앱이 열려 있는 동안 잠시 뒤 예약에 반영됩니다.</Hint><span class="row-detail" id="phone-scheduled">{scheduleLabel(schedule)}</span>{#if schedule?.exact === false}<span class="row-detail" id="phone-inexact">Android가 정확한 시각의 알람을 허용하지 않아 예약된 알림이 몇 분 늦게 올 수 있습니다. Android 설정에서 Rhythm의 ‘알람 및 리마인더’를 허용하면 제시각에 옵니다.</span>{/if}</span>{#if schedule?.exact === false}<button class="button secondary small" type="button" disabled={busy} aria-label="Android 설정 열기: 알람 및 리마인더 허용" onclick={() => openSettings('exact_alarms')}>설정 열기</button>{/if}<button class="row-icon" type="button" disabled={busy} aria-label="예약된 알림 새로고침" onclick={readSchedule}><Icon name="refresh" size={15} /></button></div>{/if}
      {#if planner && !compact}<div class="settings-row"><span class="row-label">다시 맞추기 제안 알림<Hint label="다시 맞추기 제안 알림">다시 맞추기 제안을 자동으로 찾았을 때 한 번 알립니다. 제안은 설정 › 계획의 ‘다시 맞추기 제안 자동으로 찾기’가 켜져 있어야 생기고, 직접 요청한 제안은 알리지 않습니다. 방해 금지 시간이나 알림 횟수 제한으로 미뤄진 알림은 제안이 만료되거나 계획이 바뀌면 보내지 않습니다.{#if phone} 휴대폰에서는 앱이 열려 있거나 ‘백그라운드에서 계속 실행’이 켜져 있을 때만 찾고 알립니다.{/if} 알림을 누르면 오늘에서 그 제안이 열립니다.</Hint></span><button class="switch" class:on={data.settings.replan_alerts === true} role="switch" aria-label="다시 맞추기 제안 알림" aria-checked={data.settings.replan_alerts === true} disabled={busy || !data.settings.notifications_enabled} onclick={() => save({ replan_alerts: data?.settings.replan_alerts !== true })}><span></span></button></div>{/if}
      <div class="settings-row quiet-hours"><span class="row-label">방해 금지 시간<Hint label="방해 금지 시간">이 시간에는 알림을 미뤘다가 끝난 뒤 보냅니다. 자정을 넘겨도 됩니다.</Hint>{#if serverPush}<span class="row-detail" id="quiet-hours-server">계정 서버도 이 시간에는 서버 알림을 미뤘다가 보냅니다.</span>{/if}</span>{#snippet quietStart()}<TimeField value={data!.settings.quiet_hours.start} label="시작 시간" disabled={busy} onchange={(start) => save({ quiet_hours: { ...data!.settings.quiet_hours, start: start! } })} />{/snippet}{#snippet quietEnd()}<TimeField value={data!.settings.quiet_hours.end} label="종료 시간" disabled={busy} onchange={(end) => save({ quiet_hours: { ...data!.settings.quiet_hours, end: end! } })} />{/snippet}<span class="time-range">{#if phone}<span class="time-range-part"><span aria-hidden="true">시작</span>{@render quietStart()}</span><span class="time-range-part"><span aria-hidden="true">끝</span>{@render quietEnd()}</span>{:else}{@render quietStart()}<span aria-hidden="true">–</span>{@render quietEnd()}{/if}</span><button class="switch" class:on={data.settings.quiet_hours.enabled} role="switch" aria-label="방해 금지 시간" aria-checked={data.settings.quiet_hours.enabled} disabled={busy} onclick={() => save({ quiet_hours: { ...data!.settings.quiet_hours, enabled: !data!.settings.quiet_hours.enabled } })}><span></span></button></div>
    </div>
    {#if isLinux && lifecycle}<p class="footnote" id="linux-notification-lifetime">{lifecycleNote(lifecycle)}</p>{/if}
    {#if scheduled}<p class="footnote" id="phone-notification-delivery">휴대폰에서 블록 시작 전 알림과 할 일 알림은 미리 예약해 두어 앱이 닫혀 있어도 옵니다. {#if serverPush && feedOnServer}다시 맞추기 제안, 과부하 주, 학교 게시판의 새 공지와 계정 서버가 가져온 사이버캠퍼스 소식은 계정 서버가 보내므로 앱이 닫혀 있어도 옵니다. 열람실 좌석 알림은 앱이 열려 있거나 ‘백그라운드에서 계속 실행’이 켜져 있을 때만 확인해 보냅니다.{:else if serverPush}다시 맞추기 제안, 과부하 주와 계정 서버가 가져온 사이버캠퍼스 소식은 계정 서버가 보내므로 앱이 닫혀 있어도 옵니다. 학교 게시판의 새 공지와 열람실 좌석 알림은 앱이 열려 있거나 ‘백그라운드에서 계속 실행’이 켜져 있을 때만 확인해 보냅니다.{:else if onServer}과부하 주는 계정 서버가 확인하므로 이 휴대폰에서 받으려면 아래의 ‘서버에서 휴대폰 알림 받기’를 켜 주세요. 새 공지, 열람실 좌석, 다시 맞추기 제안 알림은 앱이 열려 있거나 ‘백그라운드에서 계속 실행’이 켜져 있을 때만 확인해 보냅니다.{:else}새 공지, 열람실 좌석, 다시 맞추기 제안, 과부하 주 알림은 앱이 열려 있거나 ‘백그라운드에서 계속 실행’이 켜져 있을 때만 확인해 보냅니다.{/if}</p>{/if}

    {#if part === 'notifications' && onServer && checks && !compact && (!phone || pushRead)}
    <div class="settings-group-title"><h3 id="server-push-title">서버 알림</h3><Hint label="서버 알림">{phone ? 'Rhythm 계정의 서버가 확인한 소식을 Google 푸시(FCM)로 이 휴대폰에 보냅니다. 내용은 이 휴대폰이 만든 열쇠로 잠가 보내므로 Google은 보낸 시각과 크기만 알고, 이 휴대폰만 열 수 있습니다. 켜는 것은 이 휴대폰에만 적용되며 백업이나 기기 동기화로 옮겨 가지 않습니다. 켜면 같은 알림이 두 번 오지 않도록 이 휴대폰은 서버가 보내는 알림을 스스로 확인해 보내지 않습니다.' : `Rhythm 계정의 서버가 확인한 소식(${serverNews})을 이 계정의 휴대폰에 Google 푸시(FCM)로 보냅니다. 내용은 각 휴대폰이 만든 열쇠로 잠가 보내므로 Google은 보낸 시각과 크기만 압니다. 이 기기는 푸시를 받지 않습니다.`}</Hint></div>
    <div class="settings-group" role="group" aria-labelledby="server-push-title">
      {#if phone}
      <div class="settings-row" aria-live="polite"><span class="row-label">서버에서 휴대폰 알림 받기<span class="row-detail" class:error-text={push !== null && push.available && push.enabled && push.registered === false} id="server-push-detail">{pushLabel(push)}</span>{#if serverPush && !data.settings.notifications_enabled}<span class="row-detail" id="server-push-muted">위의 알림이 꺼져 있어 서버도 보내지 않습니다.</span>{/if}</span><button class="switch" class:on={push?.enabled === true} role="switch" aria-label="서버에서 휴대폰 알림 받기" aria-checked={push?.enabled === true} aria-describedby="server-push-detail" disabled={busy || push?.available !== true} onclick={togglePush}><span></span></button></div>
      {/if}
      <div class="settings-row" aria-live="polite"><span class="row-label">이 계정의 서버 알림<span class="row-detail" id="server-alerts-detail">{checks.server_alerts ? '켜져 있습니다. 계정 서버가 ‘서버에서 휴대폰 알림 받기’를 켠 휴대폰에 알립니다. 이 계정의 모든 기기에 적용됩니다.' : '꺼져 있습니다. 계정 서버는 어느 휴대폰에도 알리지 않습니다. 휴대폰에서 ‘서버에서 휴대폰 알림 받기’를 켜면 다시 켜집니다.'}</span></span><button class="switch" class:on={checks.server_alerts} role="switch" aria-label="이 계정의 서버 알림" aria-checked={checks.server_alerts} aria-describedby="server-alerts-detail" disabled={busy} onclick={() => void setServerCheck({ serverAlerts: !checks!.server_alerts }, checks!.server_alerts ? '이 계정의 서버 알림을 껐습니다. 계정 서버는 어느 휴대폰에도 알리지 않습니다.' : '이 계정의 서버 알림을 켰습니다.')}><span></span></button></div>
    </div>
    {/if}

    {#if !compact}
    <div class="settings-group-title"><h3 id="notification-history-title" tabindex="-1">알림 기록</h3><Hint label="알림 기록">기록은 이 기기에만 남고 공지 본문은 복사하지 않습니다. 운영체제에 전달을 요청한 것만으로는 표시나 수신이 확인되지 않습니다.</Hint></div>
    {#if data.history.length}
      <ul class="settings-group" aria-label="알림 기록">{#each showAllHistory ? data.history : data.history.slice(0, historyPreview) as item (item.id)}<li class="settings-row"><span class="row-label history-title">{item.title}<span class="row-detail">{historyLabel(item)} · {localTimestamp(item.created_at)}</span>{#if item.error}<span class="row-detail">{item.error}</span>{/if}{#if item.reason}<span class="row-detail">{item.reason}</span>{/if}</span><button class="text-button" type="button" disabled={historyBusy} aria-label={`${item.title} 공지 열기`} onclick={() => onopen(item.document_id, item.revision_id, item.id, item.attempt_count, [item.id])}>열기</button></li>{/each}</ul>
      <div class="group-footer">
        {#if data.history.length > historyPreview}<button class="text-button" type="button" aria-expanded={showAllHistory} onclick={() => showAllHistory = !showAllHistory}>{showAllHistory ? '최근 기록만 보기' : `모두 보기 (${data.history.length}개)`}</button>{/if}
        <button class="text-button" type="button" disabled={historyBusy} onclick={clearHistory}>{historyBusy ? '기록을 비우는 중…' : '알림 기록 비우기'}</button>
      </div>
    {:else}<p class="muted group-empty">저장된 알림 기록이 없습니다.</p>{/if}
    {/if}
  {:else}
    <button class="text-button" type="button" onclick={load}>다시 시도</button>
  {/if}
</div>
