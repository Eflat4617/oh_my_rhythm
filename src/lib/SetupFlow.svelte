<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import Icon from './Icon.svelte';
  import Hint from './Hint.svelte';
  import SourceSettings from './SourceSettings.svelte';
  import PersonalizationSettings from './PersonalizationSettings.svelte';
  import ProactiveSettings from './ProactiveSettings.svelte';
  import ExtensionSettings from './ExtensionSettings.svelte';
  import AvailabilitySettings from './AvailabilitySettings.svelte';
  import Progress from './Progress.svelte';
  import { fly } from './motion';
  import { contributed, enabledExtensions } from './extensions';
  import { archiveError, archiveSize, PHONE_IMPORT_BEHIND, PHONE_IMPORT_KEEP_OPEN } from './archive-format';
  import { durationLabel, minutesOf } from './planner';
  import { privacyText } from './device-sync';
  import type { AiSnapshot, AutoUpdateCheck, CatalogEntry, ClockFormat, CybercampusServerJob, CybercampusStatus, EnergyProfile, PlannerAvailability, PlatformCapabilities, ProactiveActivation, ProactiveSnapshot, Settings, Snapshot, SourceInfo, SyncStatus, Theme } from './types';
  import { isAndroid } from './platform';

  // Every control saves through the same command its Settings pane uses, so leaving midway loses nothing.
  let { snapshot, theme, busy, error, onsave, ontoggleextension, onactivation, onfinish }: {
    snapshot: Snapshot; theme: Theme; busy: boolean; error: string;
    onsave: (patch: Partial<Settings>) => void; ontoggleextension: (id: string, enabled: boolean) => void;
    onactivation: (activation: ProactiveActivation) => void; onfinish: () => void;
  } = $props();

  // The phone (PHASE6-PLAN §2.1, §2.3): the same steps in one column; it runs no classification model
  // (DECISIONS D61), and Android stops an app it sends to the background.
  const phone = isAndroid;
  // The core steps frame the steps each chosen extension contributes, in the order of their Settings panes.
  type StepId = 'start' | 'extensions' | 'planner' | 'boards' | 'cybercampus' | 'interests' | 'ai' | 'background' | 'notifications' | 'done';
  const allSteps: { id: StepId; label: string; title: string; line: string; extension?: string }[] = [
    { id: 'start', label: '시작', title: 'Rhythm에 오신 것을 환영합니다', line: `계정 없이 학교 소식과 일정을 이 기기에 모아 봅니다. ${privacyText.off} 여기서 고른 설정은 나중에 설정에서 언제든 바꿀 수 있습니다.` },
    { id: 'extensions', label: '기능', title: '사용할 기능 고르기', line: '켠 기능만 메뉴와 오늘 화면에 나타납니다. 처음에는 모두 꺼져 있고, 설정 → 확장 기능에서 언제든 바꿀 수 있습니다.' },
    { id: 'planner', label: '계획', title: '계획에 쓸 시간', line: '계획 세우기는 여기서 정한 요일과 시간 안에서만 할 일의 블록을 잡습니다. 비워 두고 나중에 설정 → 계획에서 정해도 됩니다.', extension: 'planner' },
    { id: 'boards', label: '게시판', title: '받아 볼 게시판', line: '학교 게시판 공지는 서버가 모은 공지 피드로 받습니다. 구독한 게시판의 공지를 추천과 알림에 씁니다.', extension: 'sogang_notices' },
    { id: 'cybercampus', label: '사이버캠퍼스', title: '사이버캠퍼스 연결', line: '본인 강좌의 공지와 과제·마감을 가져옵니다. 로그인 정보는 운영체제 보안 저장소에만 저장합니다.', extension: 'cybercampus' },
    { id: 'interests', label: '관심사', title: '관심사', line: '추천 순위에만 쓰입니다. 기기 동기화를 켜면 직접 넣은 관심사도 Rhythm 계정의 서버로 갑니다. 비워 두어도 됩니다.', extension: 'recommendations' },
    { id: 'ai', label: 'AI', title: '공지 분류', line: phone ? '학교 공지를 주제별로 나누고 비슷한 공지를 묶습니다. 휴대폰에서는 공지 피드가 미리 나눈 분류와 비슷한 공지를 그대로 보여 줍니다.' : '학교 공지를 주제별로 나누고 비슷한 공지를 묶습니다. 이 기기에 작은 분류 모델을 설치하면 사이버캠퍼스 공지도 나누고 뜻으로 찾는 검색도 쓸 수 있습니다. 설치하지 않아도 읽기, 검색, 추천을 모두 쓸 수 있습니다.', extension: 'ai' },
    { id: 'background', label: '백그라운드', title: '백그라운드 실행', line: phone ? '처음에는 모두 꺼져 있습니다. 휴대폰에서는 앱이 열려 있을 때만 동작하고, 나중에 설정 › 알림·백그라운드에서 ‘백그라운드에서 계속 실행’을 켜면 다른 앱으로 가거나 화면을 꺼도 계속됩니다.' : '처음에는 모두 꺼져 있습니다. 켜더라도 Rhythm이 실행 중이고 기기가 깨어 있을 때만 동작합니다.', extension: 'proactive' },
    { id: 'notifications', label: '알림', title: '알림', line: '새 공지를 운영체제 알림으로 받습니다. 처음에는 꺼져 있습니다.', extension: 'proactive' },
    { id: 'done', label: '완료', title: '준비가 끝났습니다', line: '지금까지 고른 설정입니다. 설정 → 일반에서 초기 설정을 다시 열 수 있습니다.' },
  ];
  const themes: { id: Theme; label: string; icon: string }[] = [
    { id: 'light', label: '라이트', icon: 'today' },
    { id: 'dark', label: '다크', icon: 'moon' },
    { id: 'system', label: '시스템', icon: 'monitor' },
  ];
  const clockFormats: { id: ClockFormat; label: string }[] = [
    { id: '12h', label: '12시간' },
    { id: '24h', label: '24시간' },
  ];
  const energyProfiles: { id: EnergyProfile; label: string }[] = [
    { id: 'eco', label: '절전' },
    { id: 'balanced', label: '균형' },
    { id: 'performance', label: '성능' },
  ];


  let enabled = $derived(enabledExtensions(snapshot.extensions));
  let steps = $derived(contributed(allSteps, enabled));
  // Tracked by id, so turning extensions on or off on the 기능 step keeps the place.
  let current = $state<StepId>('start');
  let step = $derived(Math.max(0, steps.findIndex((item) => item.id === current)));
  // Each step slides in from the side the user is moving towards.
  let direction = $state(1);
  let sourcesOn = $derived(enabled.has('sogang_notices') || enabled.has('cybercampus'));
  let chosen = $derived(snapshot.extensions.filter((extension) => extension.enabled).map((extension) => extension.display_name));

  let ai = $state<AiSnapshot | null>(null);
  let aiBusy = $state(false);
  let aiError = $state('');
  let embeddingEntry = $derived(ai?.catalog.find((entry) => entry.kind === 'embedding') ?? null);
  let embeddingModel = $derived(ai?.models.find((model) => model.catalog_id === embeddingEntry?.id) ?? null);
  const modelState: Record<string, string> = { pending: '내려받는 중', downloading: '내려받는 중', verifying: '확인하는 중', installed: '설치함', failed: '설치 실패', cancelled: '중단됨', missing: '파일 확인 필요' };

  let updaterConfigured = $state(false);
  // Whether this device runs the classification model; the phone shows the platform's reason instead.
  let localAi = $state<PlatformCapabilities['local_ai'] | null>(null);
  let feedOnly = $derived(phone && localAi?.supported === false);
  let autoCheck = $state<boolean | null>(null);

  let sources = $state<SourceInfo[]>([]);
  let proactive = $state<ProactiveSnapshot | null>(null);
  let subscribed = $derived(sources.filter((source) => source.supported && source.subscribed));
  // Public boards arrive through the feed; only Cybercampus is collected here.
  let cybercampusOn = $derived(enabled.has('cybercampus') && subscribed.some((source) => source.family === 'cybercampus'));
  // The weekly hours the 계획 step set, summed up for the summary.
  let hours = $state<PlannerAvailability | null>(null);
  let hoursLabel = $derived.by(() => {
    if (!hours) return '—';
    if (!hours.rules.length) return '정하지 않음';
    const days = new Set(hours.rules.map((rule) => rule.weekday)).size;
    const minutes = hours.rules.reduce((sum, rule) => sum + minutesOf(rule.end_local) - minutesOf(rule.start_local), 0);
    return `주 ${days}일 · ${durationLabel(minutes)}`;
  });
  let syncMessage = $state('');
  let syncBusy = $state(false);
  // The account keeps the eClass login on its server (B35): 가져오기 asks the server, never eClass from here.
  let serverFetches = $state(false);
  // The import 가져오기 started, followed like 설정's pane follows it (task Z8: the row kept its first line,
  // 동기화를 준비하고 있습니다, for the whole import): each step archive_status reports, then the result.
  let syncRunning = $state(false);
  // The phone: the page went hidden while it ran, so Android may have cut the network under it.
  let syncHidden = false;
  $effect(() => {
    if (!syncRunning) return;
    let active = true;
    let polling = false;
    const timer = window.setInterval(() => {
      if (!active || polling) return;
      polling = true;
      void invoke<SyncStatus>('archive_status').then(async (next) => {
        if (!active) return;
        if (next.message) syncMessage = next.message;
        if (next.running) return;
        if (phone && syncHidden) {
          const failed = (await invoke<SourceInfo[]>('archive_sources')).some((source) => source.family === 'cybercampus' && source.status === 'failed');
          if (active && failed) syncMessage = `${syncMessage} ${PHONE_IMPORT_BEHIND}`.trim();
        }
        if (active) syncRunning = false;
      }).catch(() => { /* The row keeps its last line; 설정's pane reports the job. */ }).finally(() => { polling = false; });
    }, 1000);
    const seen = () => { if (document.hidden) syncHidden = true; };
    if (phone) document.addEventListener('visibilitychange', seen);
    return () => { active = false; window.clearInterval(timer); document.removeEventListener('visibilitychange', seen); };
  });
  let summaryError = $state('');

  onMount(() => {
    void focusHeading();
    if (enabled.has('cybercampus')) void invoke<CybercampusStatus>('cybercampus_status').then((value) => { serverFetches = value.server?.on_server === true; }).catch(() => { /* The row fetches here as before. */ });
    if (phone) void invoke<PlatformCapabilities>('platform_capabilities').then((value) => { localAi = value.local_ai ?? null; }).catch(() => { /* The step keeps its line. */ });
    void invoke<boolean>('updater_configured').then(async (configured) => {
      updaterConfigured = configured;
      if (configured) autoCheck = (await invoke<AutoUpdateCheck>('updater_auto_check')).enabled;
    }).catch(() => { updaterConfigured = false; });
  });

  // The AI step polls like the AI pane, so download progress stays current.
  $effect(() => {
    if (current !== 'ai' || feedOnly) return;
    let active = true;
    let issued = 0;
    let applied = 0;
    const refresh = () => {
      const request = ++issued;
      return invoke<AiSnapshot>('ai_snapshot').then((next) => {
        // A slow answer must not replace a snapshot from a later request.
        if (!active || request < applied) return;
        applied = request;
        ai = next;
      }).catch((reason) => { if (active && request >= applied) aiError = archiveError(reason); });
    };
    void refresh();
    const timer = window.setInterval(refresh, 1000);
    return () => { active = false; window.clearInterval(timer); };
  });

  $effect(() => {
    if (current !== 'done') return;
    summaryError = '';
    void Promise.all([invoke<SourceInfo[]>('archive_sources'), invoke<ProactiveSnapshot>('proactive_snapshot')])
      .then(([nextSources, nextProactive]) => { sources = nextSources; proactive = nextProactive; })
      .catch((reason) => { summaryError = archiveError(reason); });
    hours = null;
    if (enabled.has('planner')) {
      void invoke<PlannerAvailability>('planner_get_availability').then((value) => { hours = value; })
        .catch(() => { /* The row shows —; 설정 › 계획 reports the failure. */ });
    }
  });

  async function focusHeading() {
    await tick();
    window.scrollTo({ top: 0, behavior: 'instant' });
    document.getElementById('setup-title')?.focus({ preventScroll: true });
  }

  function go(next: number) {
    direction = next < step ? -1 : 1;
    current = steps[next].id;
    void focusHeading();
  }

  async function aiCommand(command: string, args: Record<string, unknown>) {
    if (aiBusy) return;
    aiBusy = true;
    aiError = '';
    try {
      await invoke(command, args);
      ai = await invoke<AiSnapshot>('ai_snapshot');
    } catch (reason) { aiError = archiveError(reason); }
    finally { aiBusy = false; }
  }

  function install(entry: CatalogEntry) {
    return aiCommand('ai_install', { catalogId: entry.id });
  }

  async function toggleAutoCheck() {
    if (autoCheck === null) return;
    try { autoCheck = await invoke<boolean>('updater_set_auto_check', { enabled: !autoCheck }); }
    catch { /* The row keeps its previous state; Settings shows update errors. */ }
  }

  async function syncNow() {
    syncBusy = true;
    summaryError = '';
    try {
      if (serverFetches) {
        const job = await invoke<CybercampusServerJob>('cybercampus_server_refresh');
        syncMessage = job.state === 'running' ? '서버가 가져오기 시작했습니다. 끝나면 이 기기로 옵니다.' : job.problem ?? '';
        return;
      }
      const started = await invoke<SyncStatus>('archive_start', { sourceIds: ['cybercampus'], mode: 'refresh' });
      syncMessage = started.message;
      syncHidden = false;
      syncRunning = started.running;
    }
    catch (reason) { summaryError = archiveError(reason); }
    finally { syncBusy = false; }
  }
</script>

<div class="setup-flow">
  <div class="setup-column">
    <div class="brand"><span class="beat" aria-hidden="true"><i></i><i></i><i></i><i></i></span><span>Rhythm</span></div>
    <ol class="setup-steps setup-progress" aria-label="초기 설정 단계">
      {#each steps as item, index (item.id)}
        <li class:done={index < step} class:current={index === step} aria-current={index === step ? 'step' : undefined}><span aria-hidden="true">{#if index < step}<Icon name="check" size={12} />{:else}{index + 1}{/if}</span>{item.label}</li>
      {/each}
    </ol>

    <main id="main" class="settings-pane setup-body" tabindex="-1" aria-labelledby="setup-title">
      <header class="setup-header"><h1 id="setup-title" tabindex="-1">{steps[step].title}</h1><p>{steps[step].line}</p></header>
      {#if error}<p class="archive-error" role="alert">{error}</p>{/if}

      {#key current}<div in:fly={{ x: 12 * direction, y: 0 }}>
      {#if current === 'start'}
        <div class="settings-group">
          <div class="settings-row"><span class="row-label">화면 테마</span><div class="segmented" role="group" aria-label="화면 테마">{#each themes as option}<button disabled={busy} class:selected={theme === option.id} aria-pressed={theme === option.id} onclick={() => onsave({ theme: option.id })}><Icon name={option.icon} size={15} />{option.label}</button>{/each}</div></div>
          <div class="settings-row"><span class="row-label">시간 표시<span class="row-detail">{snapshot.settings.clock_format === '12h' ? '오후 9:30' : '21:30'}</span></span><div class="segmented" role="group" aria-label="시간 표시">{#each clockFormats as option}<button disabled={busy} class:selected={snapshot.settings.clock_format === option.id} aria-pressed={snapshot.settings.clock_format === option.id} onclick={() => onsave({ clock_format: option.id })}>{option.label}</button>{/each}</div></div>
          <div class="settings-row"><span class="row-label">전원 모드<Hint label="전원 모드">사이버캠퍼스 자동 동기화 간격에 적용됩니다. 절전은 60분마다, 균형은 30분, 성능은 15분마다 확인합니다. 학교 게시판 공지 피드는 전원 모드와 관계없이 30분마다 받습니다.</Hint></span><div class="segmented" role="group" aria-label="전원 모드">{#each energyProfiles as option}<button disabled={busy} class:selected={snapshot.settings.energy_profile === option.id} aria-pressed={snapshot.settings.energy_profile === option.id} onclick={() => onsave({ energy_profile: option.id })}>{option.label}</button>{/each}</div></div>
          {#if updaterConfigured}<div class="settings-row"><span class="row-label">자동으로 업데이트 확인<Hint label="자동으로 업데이트 확인">앱이 실행 중일 때 하루에 한 번 GitHub에서 새 버전을 확인해 알려 드립니다. 내려받기와 설치는 직접 고를 때만 진행합니다.</Hint></span><button class="switch" class:on={autoCheck === true} role="switch" aria-label="자동으로 업데이트 확인" aria-checked={autoCheck === true} disabled={autoCheck === null} onclick={toggleAutoCheck}><span></span></button></div>{/if}
        </div>
      {:else if current === 'extensions'}
        <ExtensionSettings extensions={snapshot.extensions} {busy} ontoggle={ontoggleextension} compact />
      {:else if current === 'planner'}
        <AvailabilitySettings desktop compact />
      {:else if current === 'boards'}
        <SourceSettings enabled extension="sogang_notices" />
      {:else if current === 'cybercampus'}
        <SourceSettings enabled extension="cybercampus" />
      {:else if current === 'interests'}
        <PersonalizationSettings desktop compact />
      {:else if current === 'ai' && feedOnly}
        <div class="settings-group"><div class="settings-row"><span class="row-label">공지 피드의 분류<span class="row-detail" id="setup-ai-feed">{localAi?.reason}</span></span></div></div>
      {:else if current === 'ai'}
        {#if aiError}<p class="archive-error" role="alert">{aiError}</p>{/if}
        {#if ai && embeddingEntry}
          {@const model = embeddingModel}
          <ul class="model-grid" aria-label="분류 모델">
            <li class="model-tile">
              <div class="model-heading"><h4>{embeddingEntry.name}</h4>{#if model?.status === 'installed'}<span class="model-check"><Icon name="check" size={13} /><span>설치됨</span></span>{/if}</div>
              <p class="model-meta">{embeddingEntry.use_case} · {archiveSize(embeddingEntry.bytes)}</p>
              {#if model && ['downloading', 'pending'].includes(model.status)}
                <label class="ai-progress"><span class="sr-only">{embeddingEntry.name} 다운로드</span><Progress max={model.expected_bytes || 1} value={model.downloaded_bytes} /><span>{archiveSize(model.downloaded_bytes)} / {archiveSize(model.expected_bytes ?? 0)}</span></label>
              {:else if model?.status === 'verifying'}<p class="model-note" role="status">무결성 확인 중</p>{/if}
              {#if !model || ['failed', 'cancelled', 'missing'].includes(model.status)}
                <div class="model-actions"><button class="button small" disabled={aiBusy || ai.busy} aria-label={`${embeddingEntry.name} 다운로드 및 설치`} onclick={() => install(embeddingEntry!)}>{model ? '이어받기' : '설치'}</button></div>
              {/if}
            </li>
          </ul>
          <p class="footnote setup-note">설치는 누를 때만 시작하며, 앱을 닫아도 다음 실행에서 이어받습니다. 나중에 설정 → AI에서 설치해도 됩니다.</p>
        {:else if !aiError}<p class="loading" role="status">모델 정보를 불러오는 중입니다…</p>{/if}
      {:else if current === 'background'}
        <ProactiveSettings desktop part="background" compact onopen={() => {}} {onactivation} />
      {:else if current === 'notifications'}
        <ProactiveSettings desktop part="notifications" compact planner={enabled.has('planner')} onopen={() => {}} {onactivation} />
      {:else}
        {#if summaryError}<p class="archive-error" role="alert">{summaryError}</p>{/if}
        <div class="settings-group" role="group" aria-label="선택한 설정">
          <div class="settings-row"><span class="row-label">켠 기능<span class="row-detail">{chosen.length ? chosen.join(', ') : '오늘만 표시합니다. 설정 → 확장 기능에서 언제든 켤 수 있습니다.'}</span></span><span class="value">{chosen.length.toLocaleString('ko-KR')}개</span></div>
          {#if enabled.has('planner')}<div class="settings-row"><span class="row-label">가용 시간</span><span class="value">{hoursLabel}</span></div>{/if}
          {#if sourcesOn}<div class="settings-row"><span class="row-label">구독한 게시판</span><span class="value">{subscribed.length.toLocaleString('ko-KR')}개</span></div>{/if}
          {#if enabled.has('ai')}<div class="settings-row"><span class="row-label">공지 분류</span><span class="value">{feedOnly ? '공지 피드' : embeddingModel ? modelState[embeddingModel.status] ?? embeddingModel.status : '나중에 설정'}</span></div>{/if}
          {#if enabled.has('proactive')}
            <div class="settings-row"><span class="row-label">자동 동기화</span><span class="value">{proactive ? (proactive.settings.scheduler_enabled ? '켜짐' : '꺼짐') : '—'}</span></div>
            <div class="settings-row"><span class="row-label">알림</span><span class="value">{proactive ? (proactive.settings.notifications_enabled ? '켜짐' : '꺼짐') : '—'}</span></div>
            {#if enabled.has('planner')}<div class="settings-row"><span class="row-label">블록 시작 전 알림</span><span class="value">{proactive ? (proactive.settings.block_reminders === true ? '켜짐' : '꺼짐') : '—'}</span></div>{/if}
          {/if}
          {#if cybercampusOn}<div class="settings-row"><span class="row-label">사이버캠퍼스 가져오기<Hint label="사이버캠퍼스 가져오기">{serverFetches ? '로그인을 서버에 맡겨 서버가 가져옵니다. 누르면 서버에 지금 가져오기를 부탁합니다.' : '본인 강좌의 공지와 과제·마감을 지금 가져옵니다.'} 학교 게시판 공지는 공지 피드로 자동으로 받습니다.</Hint>{#if syncMessage}<span class="row-detail" role="status">{syncMessage}</span>{/if}{#if phone && syncRunning}<span class="row-detail" id="setup-keep-open">{PHONE_IMPORT_KEEP_OPEN}</span>{/if}</span><button class="button secondary small" disabled={syncBusy || syncRunning} onclick={syncNow}>가져오기</button></div>{/if}
        </div>
      {/if}
      </div>{/key}
    </main>

    <footer class="setup-footer">
      {#if step < steps.length - 1}<button class="text-button" onclick={onfinish}>건너뛰기</button>{/if}
      <span class="setup-footer-actions">
        {#if step > 0}<button class="button secondary" onclick={() => go(step - 1)}>이전</button>{/if}
        {#if step < steps.length - 1}<button class="button" onclick={() => go(step + 1)}>다음</button>
        {:else}<button class="button" onclick={onfinish}>시작하기</button>{/if}
      </span>
    </footer>
  </div>
</div>
